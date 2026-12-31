@echo off
setlocal
cd /d "%~dp0.."
where cargo >nul 2>nul || (echo Rust was not found. Install it from https://rustup.rs & goto end)
rem Without this, the app asks for a Microsoft file that many computers do not have.
rem The second part keeps the name of the Windows user out of the file.
set "RUSTFLAGS=-C target-feature=+crt-static --remap-path-prefix=%USERPROFILE%=user"
echo Testing...
cargo test || (echo The tests failed. Nothing was changed in dist. & goto end)
echo Building the version for everybody. It takes a few minutes...
cargo build --release --bin suzu-music --example simulator || (echo The build failed. Nothing was changed in dist. & goto end)
if not exist dist\old mkdir dist\old
for %%n in (suzu-music suzu-music-setup) do if exist dist\%%n.exe move /y dist\%%n.exe dist\old\%%n-last.exe >nul
copy /y target\release\suzu-music.exe dist\suzu-music.exe >nul || (echo Close Suzu Music and run this again. & goto end)
copy /y target\release\suzu-music.exe dist\suzu-music-setup.exe >nul
copy /y target\release\examples\simulator.exe dist\simulator.exe >nul
echo.
echo Done. The new version is in dist.
certutil -hashfile dist\suzu-music-setup.exe SHA256
:end
pause
