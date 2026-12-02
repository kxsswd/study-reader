# 木案 StudyReader v1.2 — 全 5 端汇总整合版

本压缩包已整合全部最新修改：
1. **平板/手机顶部状态栏安全区避让**（自动下移顶栏并隐藏桌面预览按钮，全部可点）。
2. **全平台 Google Drive 直连同步**（通过 `tauri-plugin-opener` 支持 Windows / macOS / Linux / Android / iOS 拉起系统浏览器完成 OAuth 2.0 授权）。
3. **Node 24 无告警工作流 + 安卓 V2/V3 自动签名 + iOS `.ipa` 打包 + 自动发布 GitHub Release**。

## 覆盖更新到 GitHub
解压后把里面的所有文件覆盖上传到你的 GitHub 仓库（`.github/workflows/release-installers.yml` 若网页拖拽跳过，单独打开编辑粘贴即可），再点 **Actions → Run workflow**（默认 `v1.2.0`）一次产出全部 5 端安装包。
