@echo off
rem Sets the version, commits it, tags it and pushes. The pushed tag starts the GitHub release build.
setlocal
cd /d "%~dp0"

for /f "tokens=3" %%v in ('findstr /b /c:"version = " Cargo.toml') do set CURRENT=%%~v
echo Current version: %CURRENT%
set /p VERSION=New version (e.g. 1.2.3):
if "%VERSION%"=="" (echo No version given. & pause & exit /b 1)

git diff --quiet HEAD || (echo You have uncommitted changes. Commit them first. & pause & exit /b 1)
git rev-parse -q --verify "refs/tags/v%VERSION%" >nul && (echo Tag v%VERSION% already exists. & pause & exit /b 1)

powershell -NoProfile -Command "$t = [IO.File]::ReadAllText('Cargo.toml'); $t = ([regex]'(?m)^version = .*$').Replace($t, 'version = ' + [char]34 + $env:VERSION + [char]34, 1); [IO.File]::WriteAllText('Cargo.toml', $t)" || (pause & exit /b 1)
cargo update -w || (pause & exit /b 1)

git add Cargo.toml Cargo.lock
git diff --cached --quiet || git commit -m "Release v%VERSION%" || (pause & exit /b 1)
git tag -a "v%VERSION%" -m "v%VERSION%" || (pause & exit /b 1)
git push --follow-tags || (pause & exit /b 1)

echo.
echo Pushed v%VERSION%. When the Release workflow finishes on GitHub, publish the draft under Releases.
pause
