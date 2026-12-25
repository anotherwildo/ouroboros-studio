@rem Builds and registers Steinberg's sample ASIO driver, for the test builds: it makes test
@rem tones and needs no hardware. Expects their SDK (github.com/audiosdk/asio) in sdk\
for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -property installationPath`) do call "%%i\VC\Auxiliary\Build\vcvars64.bat"
cd sdk\driver\asiosample
(echo LIBRARY ASIOSample& echo EXPORTS& echo DllGetClassObject PRIVATE& echo DllCanUnloadNow PRIVATE& echo DllRegisterServer PRIVATE& echo DllUnregisterServer PRIVATE) > sample.def
cl /nologo /LD /EHsc /MT /permissive /w /D WIN32 /D _WINDOWS /D _CRT_SECURE_NO_DEPRECATE /I ..\..\common /I . asiosmpl.cpp wintimer.cpp ..\..\common\combase.cpp ..\..\common\dllentry.cpp ..\..\common\register.cpp /Fe:ASIOSample.dll /link /DEF:sample.def winmm.lib ole32.lib user32.lib advapi32.lib uuid.lib
if errorlevel 1 exit /b 1
regsvr32 /s ASIOSample.dll
if errorlevel 1 exit /b 1
reg query HKLM\SOFTWARE\ASIO /s
