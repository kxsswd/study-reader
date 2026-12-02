@echo off
chcp 65001 >nul
echo === 木案 StudyReader Windows 安装包一键构建 ===
echo 1. 安装 Tauri CLI 依赖...
call npm install
if errorlevel 1 goto :err
echo 2. 编译生成 Windows .exe (NSIS) 与 .msi 安装包...
call npm run build:desktop
if errorlevel 1 goto :err
echo.
echo 构建完成！安装包位于：src-tauri\target\release\bundle\nsis\ 与 msi\
pause
exit /b 0
:err
echo 构建失败，请确认已安装 Node.js、Rust (rustup) 及 Visual Studio C++ 生成工具。
pause
exit /b 1
