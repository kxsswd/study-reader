use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine as _};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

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

#[tauri::command]
async fn gdrive_oauth_login(
    app: tauri::AppHandle,
    client_id: String,
    client_secret: String,
) -> Result<TokenResponse, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("无法监听本地回调端口: {e}"))?;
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

    app.opener()
        .open_url(&auth_url, None::<&str>)
        .map_err(|e| format!("无法拉起系统浏览器: {e}"))?;

    let code = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        let (mut stream, _) = listener
            .accept()
            .map_err(|e| format!("等待授权回调失败: {e}"))?;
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
                        extracted_code =
                            Some(urlencoding::decode(v).unwrap_or_default().into_owned());
                    }
                }
            }
        }

        let html = "<!doctype html><meta charset=utf-8><body style='font-family:sans-serif;text-align:center;padding:48px'><h2>授权成功</h2><p>可以关闭此页面并返回「木案 StudyReader」。</p></body>";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
            html.len(),
            html
        );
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
async fn gdrive_refresh_token(
    client_id: String,
    client_secret: String,
    refresh_token: String,
) -> Result<TokenResponse, String> {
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
    let q = format!(
        "name='{}' and mimeType='application/vnd.google-apps.folder' and trashed=false",
        SYNC_FOLDER_NAME
    );
    let url = format!(
        "https://www.googleapis.com/drive/v3/files?q={}&fields=files(id,name)",
        urlencoding::encode(&q)
    );
    let res: serde_json::Value = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    if let Some(id) = res["files"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|f| f["id"].as_str())
    {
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

async fn find_snapshot_file_id(
    client: &reqwest::Client,
    token: &str,
    folder_id: &str,
) -> Result<Option<String>, String> {
    let q = format!(
        "name='{}' and '{}' in parents and trashed=false",
        SYNC_FILE_NAME, folder_id
    );
    let url = format!(
        "https://www.googleapis.com/drive/v3/files?q={}&fields=files(id,name)",
        urlencoding::encode(&q)
    );
    let res: serde_json::Value = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(res["files"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|f| f["id"].as_str())
        .map(|s| s.to_string()))
}

#[tauri::command]
async fn gdrive_pull_snapshot(access_token: String) -> Result<PullResult, String> {
    let client = reqwest::Client::new();
    let folder_id = find_or_create_folder(&client, &access_token).await?;
    let Some(file_id) = find_snapshot_file_id(&client, &access_token, &folder_id).await? else {
        return Ok(PullResult {
            found: false,
            content: None,
        });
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
    Ok(PullResult {
        found: true,
        content: Some(text),
    })
}

#[tauri::command]
async fn gdrive_push_snapshot(access_token: String, content: String) -> Result<String, String> {
    let client = reqwest::Client::new();
    let folder_id = find_or_create_folder(&client, &access_token).await?;
    if let Some(file_id) = find_snapshot_file_id(&client, &access_token, &folder_id).await? {
        let url = format!(
            "https://www.googleapis.com/upload/drive/v3/files/{file_id}?uploadType=media"
        );
        let resp = client
            .patch(&url)
            .bearer_auth(&access_token)
            .header("Content-Type", "application/json")
            .body(content)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!(
                "上传更新失败: {}",
                resp.text().await.unwrap_or_default()
            ));
        }
        return Ok(file_id);
    }

    let boundary = "studyreader_sync_boundary_v12";
    let metadata = serde_json::json!({
        "name": SYNC_FILE_NAME,
        "parents": [folder_id]
    });
    let body = format!(
        "--{b}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{}\r\n--{b}\r\nContent-Type: application/json\r\n\r\n{}\r\n--{b}--",
        metadata,
        content,
        b = boundary
    );
    let resp = client
        .post("https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart")
        .bearer_auth(&access_token)
        .header(
            "Content-Type",
            format!("multipart/related; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!(
            "创建云端快照失败: {}",
            resp.text().await.unwrap_or_default()
        ));
    }
    Ok("created".into())
}

#[tauri::command]
async fn save_snapshot_native(
    app: tauri::AppHandle,
    default_name: String,
    content: String,
) -> Result<Option<String>, String> {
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


#[derive(Serialize)]
struct UpdateCheckResult {
    version: String,
    current_version: String,
    notes: String,
    release_url: String,
    windows_exe: String,
    android_apk: String,
    ios_ipa: String,
}

#[derive(Serialize, Clone)]
struct DownloadProgressPayload {
    downloaded: u64,
    total: u64,
    percent: u8,
}

#[tauri::command]
async fn check_app_update(repo: String) -> Result<UpdateCheckResult, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("StudyReader/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;

    let api_url = format!("https://api.github.com/repos/{}/releases/latest", repo.trim());
    if let Ok(resp) = client.get(&api_url).send().await {
        if resp.status().is_success() {
            if let Ok(rel) = resp.json::<serde_json::Value>().await {
                let tag = rel["tag_name"].as_str().unwrap_or("").trim_start_matches('v').to_string();
                if !tag.is_empty() {
                    let mut windows_exe = String::new();
                    let mut android_apk = String::new();
                    let mut ios_ipa = String::new();
                    if let Some(assets) = rel["assets"].as_array() {
                        for a in assets {
                            let name = a["name"].as_str().unwrap_or("").to_lowercase();
                            let url = a["browser_download_url"].as_str().unwrap_or("").to_string();
                            if name.ends_with(".exe") && windows_exe.is_empty() {
                                windows_exe = url;
                            } else if name.ends_with(".apk") && android_apk.is_empty() {
                                android_apk = url;
                            } else if name.ends_with(".ipa") && ios_ipa.is_empty() {
                                ios_ipa = url;
                            }
                        }
                    }
                    return Ok(UpdateCheckResult {
                        version: tag,
                        current_version: env!("CARGO_PKG_VERSION").to_string(),
                        notes: rel["body"].as_str().unwrap_or("").to_string(),
                        release_url: rel["html_url"].as_str().unwrap_or("").to_string(),
                        windows_exe,
                        android_apk,
                        ios_ipa,
                    });
                }
            }
        }
    }

    // Fallback to GitHub Pages static version.json
    let fallback_url = "https://kxsswd.github.io/study-reader/version.json";
    let resp = client.get(fallback_url).send().await.map_err(|e| format!("无法连接更新源: {e}"))?;
    let val: serde_json::Value = resp.json().await.map_err(|e| format!("解析版本清单失败: {e}"))?;
    Ok(UpdateCheckResult {
        version: val["version"].as_str().unwrap_or(env!("CARGO_PKG_VERSION")).trim_start_matches('v').to_string(),
        current_version: env!("CARGO_PKG_VERSION").to_string(),
        notes: val["notes"].as_str().unwrap_or("").to_string(),
        release_url: val["release_url"].as_str().unwrap_or("https://github.com/kxsswd/study-reader/releases/latest").to_string(),
        windows_exe: val["windows_exe"].as_str().unwrap_or("").to_string(),
        android_apk: val["android_apk"].as_str().unwrap_or("").to_string(),
        ios_ipa: val["ios_ipa"].as_str().unwrap_or("").to_string(),
    })
}

#[tauri::command]
async fn download_and_run_windows_installer(
    app: tauri::AppHandle,
    url: String,
    version: String,
) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("StudyReader/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("下载安装包失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载返回异常状态码: {}", resp.status()));
    }
    let total = resp.content_length().unwrap_or(0);
    let safe_ver: String = version.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect();
    let dest = std::env::temp_dir().join(format!("StudyReader-Setup-{safe_ver}.exe"));
    let mut file = std::fs::File::create(&dest).map_err(|e| format!("无法写入临时文件: {e}"))?;
    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 0;

    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("读取下载流失败: {e}"))? {
        file.write_all(&chunk).map_err(|e| format!("写入安装包失败: {e}"))?;
        downloaded += chunk.len() as u64;
        let pct = if total > 0 { ((downloaded.saturating_mul(100)) / total).min(100) as u8 } else { 0 };
        if pct != last_pct {
            last_pct = pct;
            let _ = app.emit("update-download-progress", DownloadProgressPayload { downloaded, total, percent: pct });
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    let _ = app.emit("update-download-progress", DownloadProgressPayload { downloaded, total: total.max(downloaded), percent: 100 });

    #[cfg(target_os = "windows")]
    {
        let launched = std::process::Command::new(&dest).spawn().is_ok()
            || std::process::Command::new("cmd")
                .args(["/C", "start", "", &dest.to_string_lossy()])
                .spawn()
                .is_ok();
        if !launched {
            return Err(format!("无法启动安装程序，请手动运行: {}", dest.to_string_lossy()));
        }
        std::thread::sleep(std::time::Duration::from_millis(600));
        app.exit(0);
    }

    Ok(dest.to_string_lossy().into_owned())
}


#[tauri::command]
async fn download_android_apk_in_app(
    app: tauri::AppHandle,
    url: String,
    version: String,
) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("StudyReader/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("下载 APK 失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载返回异常状态码: {}", resp.status()));
    }
    let total = resp.content_length().unwrap_or(0);
    let safe_ver: String = version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
        .collect();
    let filename = format!("StudyReader-v{safe_ver}.apk");

    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    // Prioritize app_cache_dir() first so Android FileProvider (<cache-path>) can share & install directly without storage permissions
    if let Ok(cache) = app.path().app_cache_dir() {
        candidates.push(cache.join("updates").join(&filename));
        candidates.push(cache.join(&filename));
    }
    if let Ok(data) = app.path().app_data_dir() {
        candidates.push(data.join("updates").join(&filename));
    }
    if let Ok(dl) = app.path().download_dir() {
        candidates.push(dl.join(&filename));
    }
    #[cfg(target_os = "android")]
    {
        candidates.push(std::path::PathBuf::from("/storage/emulated/0/Download").join(&filename));
    }
    candidates.push(std::env::temp_dir().join(&filename));

    let mut dest_and_file: Option<(std::path::PathBuf, std::fs::File)> = None;
    let mut last_err = String::new();
    for cand in candidates {
        if let Some(parent) = cand.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::File::create(&cand) {
            Ok(f) => {
                dest_and_file = Some((cand, f));
                break;
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }
    let (dest, mut file) = dest_and_file
        .ok_or_else(|| format!("无法创建本地 APK 文件: {last_err}"))?;

    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 0;
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("读取 APK 数据流失败: {e}"))? {
        file.write_all(&chunk).map_err(|e| format!("写入 APK 失败: {e}"))?;
        downloaded += chunk.len() as u64;
        let pct = if total > 0 {
            ((downloaded.saturating_mul(100)) / total).min(100) as u8
        } else {
            0
        };
        if pct != last_pct {
            last_pct = pct;
            let _ = app.emit(
                "update-download-progress",
                DownloadProgressPayload {
                    downloaded,
                    total,
                    percent: pct,
                },
            );
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    let _ = app.emit(
        "update-download-progress",
        DownloadProgressPayload {
            downloaded,
            total: total.max(downloaded),
            percent: 100,
        },
    );

    Ok(dest.to_string_lossy().into_owned())
}


#[derive(Serialize)]
struct CustomSyncHttpResponse {
    status: u16,
    body: String,
}

#[tauri::command]
async fn custom_sync_request(
    method: String,
    url: String,
    token: String,
    body: String,
) -> Result<CustomSyncHttpResponse, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("StudyReader/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let m = reqwest::Method::from_bytes(method.trim().to_uppercase().as_bytes())
        .map_err(|e| format!("无效请求方法: {e}"))?;
    let mut req = client.request(m, url.trim());
    if !token.trim().is_empty() {
        req = req.bearer_auth(token.trim());
    }
    if !body.is_empty() {
        req = req.header("Content-Type", "application/json").body(body);
    }
    let resp = req.send().await.map_err(|e| format!("连接自建同步服务器失败: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    Ok(CustomSyncHttpResponse { status, body: text })
}


#[derive(Serialize)]
struct CustomSyncBlobHeadResponse {
    exists: bool,
    status: u16,
    size: u64,
}

#[derive(Serialize)]
struct CustomSyncBlobDownloadResponse {
    status: u16,
    size: u64,
    data_b64: String,
}

#[derive(Serialize, Clone)]
struct BlobSyncProgressPayload {
    book_id: String,
    downloaded: u64,
    total: u64,
    percent: u8,
}

#[tauri::command]
async fn custom_sync_blob_head(
    url: String,
    token: String,
) -> Result<CustomSyncBlobHeadResponse, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("StudyReader/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.head(url.trim());
    if !token.trim().is_empty() {
        req = req.bearer_auth(token.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("检查云端书籍失败: {e}"))?;
    let status = resp.status().as_u16();
    let size = resp.content_length().unwrap_or(0);
    Ok(CustomSyncBlobHeadResponse {
        exists: status == 200,
        status,
        size,
    })
}

#[tauri::command]
async fn custom_sync_blob_upload(
    url: String,
    token: String,
    data_b64: String,
) -> Result<CustomSyncHttpResponse, String> {
    let bytes = STANDARD
        .decode(data_b64.trim())
        .map_err(|e| format!("书籍数据编码无效: {e}"))?;
    let client = reqwest::Client::builder()
        .user_agent(format!("StudyReader/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client
        .put(url.trim())
        .header("Content-Type", "application/octet-stream")
        .body(bytes);
    if !token.trim().is_empty() {
        req = req.bearer_auth(token.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("上传书籍到自建服务器失败: {e}"))?;
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    Ok(CustomSyncHttpResponse { status, body })
}

#[tauri::command]
async fn custom_sync_blob_download(
    app: tauri::AppHandle,
    url: String,
    token: String,
    book_id: String,
) -> Result<CustomSyncBlobDownloadResponse, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("StudyReader/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.get(url.trim());
    if !token.trim().is_empty() {
        req = req.bearer_auth(token.trim());
    }
    let mut resp = req
        .send()
        .await
        .map_err(|e| format!("从自建服务器下载书籍失败: {e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Ok(CustomSyncBlobDownloadResponse {
            status,
            size: 0,
            data_b64: String::new(),
        });
    }
    let total = resp.content_length().unwrap_or(0);
    let mut buf: Vec<u8> = if total > 0 && total <= 220 * 1024 * 1024 {
        Vec::with_capacity(total as usize)
    } else {
        Vec::new()
    };
    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 0;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取书籍下载流失败: {e}"))?
    {
        buf.extend_from_slice(&chunk);
        downloaded += chunk.len() as u64;
        let pct = if total > 0 {
            ((downloaded.saturating_mul(100)) / total).min(100) as u8
        } else {
            0
        };
        if pct != last_pct {
            last_pct = pct;
            let _ = app.emit(
                "blob-sync-progress",
                BlobSyncProgressPayload {
                    book_id: book_id.clone(),
                    downloaded,
                    total,
                    percent: pct,
                },
            );
        }
    }
    let _ = app.emit(
        "blob-sync-progress",
        BlobSyncProgressPayload {
            book_id,
            downloaded,
            total: total.max(downloaded),
            percent: 100,
        },
    );
    let data_b64 = STANDARD.encode(&buf);
    Ok(CustomSyncBlobDownloadResponse {
        status,
        size: downloaded,
        data_b64,
    })
}

#[tauri::command]
fn open_external_url(app: tauri::AppHandle, url: String) -> Result<(), String> {
    app.opener()
        .open_url(&url, None::<&str>)
        .map_err(|e| format!("无法打开链接: {e}"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_sql::Builder::default().build())
        .invoke_handler(tauri::generate_handler![
            gdrive_oauth_login,
            gdrive_refresh_token,
            gdrive_pull_snapshot,
            gdrive_push_snapshot,
            save_snapshot_native,
            check_app_update,
            download_and_run_windows_installer,
            download_android_apk_in_app,
            custom_sync_request,
            custom_sync_blob_head,
            custom_sync_blob_upload,
            custom_sync_blob_download,
            open_external_url
        ])
        .run(tauri::generate_context!())
        .expect("error while running StudyReader");
}
