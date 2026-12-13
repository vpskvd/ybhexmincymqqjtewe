@echo off
setlocal
for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "TEST_VS=%%i"
if not defined TEST_VS exit /b 1
call "%TEST_VS%\VC\Auxiliary\Build\vcvarsall.bat" x86
if errorlevel 1 exit /b 1
if not exist "%~dp0out" mkdir "%~dp0out"
cl /nologo /W4 /O2 /MT /Fe"%~dp0out\probe-host.exe" /Fo"%~dp0out\host.obj" "%~dp0host.cpp"
if errorlevel 1 exit /b 1
cl /nologo /W4 /O2 /MT /LD /Fe"%~dp0out\probe.dll" /Fo"%~dp0out\probe.obj" "%~dp0probe.cpp" /link /IMPLIB:"%~dp0out\probe.lib"
if errorlevel 1 exit /b 1
cl /nologo /W4 /O2 /MT /LD /Fe"%~dp0out\adopt.dll" /Fo"%~dp0out\adopt.obj" "%~dp0adopt.cpp" /link /IMPLIB:"%~dp0out\adopt.lib"
exit /b %errorlevel%
