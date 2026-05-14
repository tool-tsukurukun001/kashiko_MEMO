@echo off
chcp 65001 >nul
set "EXE=%~dp0src-tauri\target\release\tauri-app.exe"
if not exist "%EXE%" (
  echo まずプロジェクトフォルダで npm run tauri build を実行してください。
  pause
  exit /b 1
)
start "" "%EXE%"
