# 木案 StudyReader v1.0.1 — Google 云端硬盘直连同步版

## 新增能力
- **真实 Google OAuth 2.0 (PKCE) + Google Drive API v3 双向同步**（由 Rust 原生执行，无跨域限制）。
- 自动在你的 Google 云端硬盘创建 `/StudyReader_Sync/StudyReader_Sync_Snapshot.json`，启动时自动拉取并按策略智能合并小书架、标注、生词本与密码本。
- **原生系统「另存为」对话框**：点击「另存同步快照」直接弹出系统保存框选择目录。

## 3 分钟免费申请自己的 Google OAuth Client ID
1. 打开 Google Cloud Console（`console.cloud.google.com`）→ 新建一个项目（例如 `StudyReader`）。
2. 左侧菜单 **API 和服务 → 库** → 搜索 **Google Drive API** → 点击 **启用**。
3. 左侧菜单 **API 和服务 → OAuth 同意屏幕** → 选择 **外部（External）**，填应用名称 `StudyReader`，并在 **测试用户（Test users）** 里加上你自己的 Gmail 邮箱。
4. 左侧菜单 **凭据 → 创建凭据 → OAuth 客户端 ID** → 应用类型选 **桌面应用（Desktop app）** → 创建后复制 **Client ID** 和 **Client Secret**。
5. 打开安装好的 **木案 StudyReader v1.1** → 点击顶栏 **「☁️ 云同步」** → 粘贴 Client ID 与 Client Secret → 点击 **「授权登录 Drive」**，在弹出的浏览器里点允许即可永久启用自动同步。
