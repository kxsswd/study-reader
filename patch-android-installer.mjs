import fs from "node:fs";
import path from "node:path";

const androidMain = process.argv[2] || "src-tauri/gen/android/app/src/main";
const manifestPath = path.join(androidMain, "AndroidManifest.xml");
const xmlDir = path.join(androidMain, "res", "xml");
const filePathsXml = path.join(xmlDir, "studyreader_file_paths.xml");

if (!fs.existsSync(manifestPath)) {
  throw new Error(`AndroidManifest.xml not found at ${manifestPath}`);
}

// 1. Write FileProvider paths XML covering cache-path, files-path, and external dirs
fs.mkdirSync(xmlDir, { recursive: true });
fs.writeFileSync(
  filePathsXml,
  `<?xml version="1.0" encoding="utf-8"?>
<paths xmlns:android="http://schemas.android.com/apk/res/android">
  <cache-path name="sr_cache" path="." />
  <files-path name="sr_files" path="." />
  <external-cache-path name="sr_ext_cache" path="." />
  <external-path name="sr_external" path="." />
</paths>
`,
  "utf8"
);
console.log("OK: wrote", filePathsXml);

// 2. Patch AndroidManifest.xml with REQUEST_INSTALL_PACKAGES and dedicated FileProvider
let manifest = fs.readFileSync(manifestPath, "utf8");
if (!manifest.includes("android.permission.REQUEST_INSTALL_PACKAGES")) {
  manifest = manifest.replace(
    /<manifest([^>]*)>/,
    `<manifest$1>\n    <uses-permission android:name="android.permission.REQUEST_INSTALL_PACKAGES" />`
  );
}
if (!manifest.includes("studyreader.fileprovider")) {
  const providerXml = `
        <provider
            android:name="androidx.core.content.FileProvider"
            android:authorities="\${applicationId}.studyreader.fileprovider"
            android:exported="false"
            android:grantUriPermissions="true">
            <meta-data
                android:name="android.support.FILE_PROVIDER_PATHS"
                android:resource="@xml/studyreader_file_paths" />
        </provider>
    </application>`;
  manifest = manifest.replace("</application>", providerXml);
}
fs.writeFileSync(manifestPath, manifest, "utf8");
console.log("OK: patched", manifestPath);

// 3. Locate MainActivity.kt and inject StudyReaderAndroidInstaller JavascriptInterface
function findMainActivity(dir) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      const hit = findMainActivity(full);
      if (hit) return hit;
    } else if (entry.name === "MainActivity.kt") {
      return full;
    }
  }
  return null;
}

const mainActivityPath = findMainActivity(path.join(androidMain, "java"));
if (!mainActivityPath) {
  throw new Error(`MainActivity.kt not found under ${path.join(androidMain, "java")}`);
}

const origKt = fs.readFileSync(mainActivityPath, "utf8");
const pkgMatch = origKt.match(/^package\s+([^\s]+)/m);
const pkgName = pkgMatch ? pkgMatch[1] : "com.studyreader.app";

const patchedKt = `package ${pkgName}

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.core.content.FileProvider
import java.io.File

class MainActivity : TauriActivity() {
  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    webView.addJavascriptInterface(AndroidApkInstallerBridge(this), "StudyReaderAndroidInstaller")
  }
}

private class AndroidApkInstallerBridge(private val activity: Activity) {
  @JavascriptInterface
  fun canInstall(): Boolean {
    return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      activity.packageManager.canRequestPackageInstalls()
    } else {
      true
    }
  }

  @JavascriptInterface
  fun requestInstallPermission(): String {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !activity.packageManager.canRequestPackageInstalls()) {
      activity.runOnUiThread {
        val intent = Intent(
          Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
          Uri.parse("package:" + activity.packageName)
        ).apply {
          addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        activity.startActivity(intent)
      }
      return "OPENED_SETTINGS"
    }
    return "GRANTED"
  }

  @JavascriptInterface
  fun installApk(apkPath: String): String {
    return try {
      val file = File(apkPath)
      if (!file.exists()) return "ERROR:安装包文件不存在"
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !activity.packageManager.canRequestPackageInstalls()) {
        requestInstallPermission()
        return "NEED_PERMISSION"
      }
      val uri = FileProvider.getUriForFile(
        activity,
        activity.packageName + ".studyreader.fileprovider",
        file
      )
      val intent = Intent(Intent.ACTION_VIEW).apply {
        setDataAndType(uri, "application/vnd.android.package-archive")
        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)
      }
      activity.runOnUiThread {
        activity.startActivity(intent)
      }
      "LAUNCHED"
    } catch (e: Exception) {
      "ERROR:" + (e.message ?: e.toString())
    }
  }
}
`;
fs.writeFileSync(mainActivityPath, patchedKt, "utf8");
console.log("OK: patched", mainActivityPath);
