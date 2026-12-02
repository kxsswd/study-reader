@echo off
chcp 65001 >nul
echo === 木案 StudyReader v1.2 Windows 安装包一键构建 ===
call npm install
if errorlevel 1 goto :err
call npm run build:desktop
if errorlevel 1 goto :err
echo 构建完成！安装包位于 src-tauri\target\release\bundle\nsis\ 与 msi\
pause
exit /b 0
:err
echo 构建失败，请确认已安装 Node.js、Rust 及 Visual Studio C++ 生成工具。
pause
exit /b 1
