@echo off
setlocal
set "CL="
if /i "%~2"=="hint" set "CL=/DDG_HINT_EXPERIMENT"
rem Run from an x64 MSVC developer prompt in the repo root. This only builds.
if "%~1"=="" exit /b 2
set "km=%~f1\Include\10.0.26100.0\km"
set "kl=%~f1\Lib\10.0.26100.0\km\x64"
if not exist "%km%\fltKernel.h" exit /b 2
if not exist "target\filter-out" mkdir "target\filter-out"
cl /nologo /c /kernel /W4 /WX /O2 /GS /Zl /D_AMD64_ /DAMD64 /D_WIN64 /D_WIN32_WINNT=0x0A00 /DNTDDI_VERSION=0x0A00000C /I"%km%" /external:anglebrackets /external:W0 /Fotarget\filter-out\dglab.obj lab\filter\dglab.c || exit /b 1
link /nologo /driver /subsystem:native /kernel /nodefaultlib /entry:GsDriverEntry /out:target\filter-out\dglab.sys target\filter-out\dglab.obj /libpath:"%kl%" fltmgr.lib ntoskrnl.lib bufferoverflowfastfailk.lib || exit /b 1
cl /nologo /W4 /WX /O2 /MT /Fotarget\filter-out\runner.obj /Fetarget\filter-out\runner.exe lab\filter\runner.c FltLib.lib Advapi32.lib
