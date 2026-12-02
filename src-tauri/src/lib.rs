use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use tauri_plugin_dialog::DialogExt;

const SYNC_FOLDER_NAME: &str = "StudyReader_Sync";
const SYNC_FILE_NAME: &str = "StudyReader_Sync_Snapshot.json";

#[derive(Serialize, Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
}

#[derive(Serialize)]
struct PullResult {
    found: bool,
    content: Option<String>,
}

fn open_system_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[allow(unreachable_code)]
    Err("当前平台暂不支持自动拉起系统浏览器，请使用快照导入导出".into())
}

#[tauri::command]
async fn gdrive_oauth_login(client_id: String, client_secret: String) -> Result<TokenResponse, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("无法监听本地回调端口: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}");

    let mut rand_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut rand_bytes);
    let verifier = URL_SAFE_NO_PAD.encode(rand_bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));

    let auth_url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&code_challenge={}&code_challenge_method=S256",
        urlencoding::encode(&client_id),
        urlencoding::encode(&redirect_uri),
        urlencoding::encode("https://www.googleapis.com/auth/drive.file"),
        urlencoding::encode(&challenge),
    );

    open_system_browser(&auth_url)?;

    let code = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        let (mut stream, _) = listener.accept().map_err(|e| format!("等待授权回调失败: {e}"))?;
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
        let req = String::from_utf8_lossy(&buf[..n]);
        let first_line = req.lines().next().unwrap_or("");
        let path = first_line.split_whitespace().nth(1).unwrap_or("");

        let mut extracted_code = None;
        if let Some(q) = path.split('?').nth(1) {
            for pair in q.split('&') {
                let mut kv = pair.splitn(2, '=');
                if kv.next() == Some("code") {
                    if let Some(v) = kv.next() {
                        extracted_code = Some(urlencoding::decode(v).unwrap_or_default().into_owned());
                    }
                }
            }
        }

        let html = "<!doctype html><meta charset=utf-8><body style='font-family:sans-serif;text-align:center;padding:48px'><h2>授权成功</h2><p>可以关闭此页面并返回「木案 StudyReader」。</p></body>";
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}", html.len(), html);
        let _ = stream.write_all(resp.as_bytes());
        extracted_code.ok_or_else(|| "未从回调中获取授权码（可能取消了授权）".to_string())
    })
    .await
    .map_err(|e| e.to_string())??;

    let client = reqwest::Client::new();
    let mut form = vec![
        ("code", code),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("grant_type", "authorization_code".to_string()),
        ("code_verifier", verifier),
    ];
    if !client_secret.trim().is_empty() {
        form.push(("client_secret", client_secret));
    }

    let resp = client
        .post("https://oauth2.googleapis.com/token")
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("请求 Google Token 接口失败: {e}"))?;

    if !resp.status().is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Google Token 交换失败: {body}"));
    }
    resp.json::<TokenResponse>().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn gdrive_refresh_token(client_id: String, client_secret: String, refresh_token: String) -> Result<TokenResponse, String> {
    let client = reqwest::Client::new();
    let mut form = vec![
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token".to_string()),
    ];
    if !client_secret.trim().is_empty() {
        form.push(("client_secret", client_secret));
    }
    let resp = client
        .post("https://oauth2.googleapis.com/token")
        .form(&form)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("刷新令牌失败: {body}"));
    }
    resp.json::<TokenResponse>().await.map_err(|e| e.to_string())
}

async fn find_or_create_folder(client: &reqwest::Client, token: &str) -> Result<String, String> {
    let q = format!("name='{}' and mimeType='application/vnd.google-apps.folder' and trashed=false", SYNC_FOLDER_NAME);
    let url = format!("https://www.googleapis.com/drive/v3/files?q={}&fields=files(id,name)", urlencoding::encode(&q));
    let res: serde_json::Value = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    if let Some(id) = res["files"].as_array().and_then(|a| a.first()).and_then(|f| f["id"].as_str()) {
        return Ok(id.to_string());
    }

    let created: serde_json::Value = client
        .post("https://www.googleapis.com/drive/v3/files")
        .bearer_auth(token)
        .json(&serde_json::json!({
            "name": SYNC_FOLDER_NAME,
            "mimeType": "application/vnd.google-apps.folder"
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    created["id"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or_else(|| "无法创建 Google Drive 同步文件夹".to_string())
}

async fn find_snapshot_file_id(client: &reqwest::Client, token: &str, folder_id: &str) -> Result<Option<String>, String> {
    let q = format!("name='{}' and '{}' in parents and trashed=false", SYNC_FILE_NAME, folder_id);
    let url = format!("https://www.googleapis.com/drive/v3/files?q={}&fields=files(id,name)", urlencoding::encode(&q));
    let res: serde_json::Value = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(res["files"].as_array().and_then(|a| a.first()).and_then(|f| f["id"].as_str()).map(|s| s.to_string()))
}

#[tauri::command]
async fn gdrive_pull_snapshot(access_token: String) -> Result<PullResult, String> {
    let client = reqwest::Client::new();
    let folder_id = find_or_create_folder(&client, &access_token).await?;
    let Some(file_id) = find_snapshot_file_id(&client, &access_token, &folder_id).await? else {
        return Ok(PullResult { found: false, content: None });
    };
    let url = format!("https://www.googleapis.com/drive/v3/files/{file_id}?alt=media");
    let text = client
        .get(&url)
        .bearer_auth(&access_token)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    Ok(PullResult { found: true, content: Some(text) })
}

#[tauri::command]
async fn gdrive_push_snapshot(access_token: String, content: String) -> Result<String, String> {
    let client = reqwest::Client::new();
    let folder_id = find_or_create_folder(&client, &access_token).await?;
    if let Some(file_id) = find_snapshot_file_id(&client, &access_token, &folder_id).await? {
        let url = format!("https://www.googleapis.com/upload/drive/v3/files/{file_id}?uploadType=media");
        let resp = client
            .patch(&url)
            .bearer_auth(&access_token)
            .header("Content-Type", "application/json")
            .body(content)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("上传更新失败: {}", resp.text().await.unwrap_or_default()));
        }
        return Ok(file_id);
    }

    let boundary = "studyreader_sync_boundary_v11";
    let metadata = serde_json::json!({
        "name": SYNC_FILE_NAME,
        "parents": [folder_id]
    });
    let body = format!(
        "--{b}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{}\r\n--{b}\r\nContent-Type: application/json\r\n\r\n{}\r\n--{b}--",
        metadata, content, b = boundary
    );
    let resp = client
        .post("https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart")
        .bearer_auth(&access_token)
        .header("Content-Type", format!("multipart/related; boundary={boundary}"))
        .body(body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("创建云端快照失败: {}", resp.text().await.unwrap_or_default()));
    }
    Ok("created".into())
}

#[tauri::command]
async fn save_snapshot_native(app: tauri::AppHandle, default_name: String, content: String) -> Result<Option<String>, String> {
    let path = app
        .dialog()
        .file()
        .set_file_name(&default_name)
        .add_filter("JSON", &["json"])
        .blocking_save_file();
    if let Some(fp) = path {
        let p = fp.into_path().map_err(|e| e.to_string())?;
        std::fs::write(&p, content).map_err(|e| e.to_string())?;
        return Ok(Some(p.to_string_lossy().into_owned()));
    }
    Ok(None)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_sql::Builder::default().build())
        .invoke_handler(tauri::generate_handler![
            gdrive_oauth_login,
            gdrive_refresh_token,
            gdrive_pull_snapshot,
            gdrive_push_snapshot,
            save_snapshot_native
        ])
        .run(tauri::generate_context!())
        .expect("error while running StudyReader");
}
