@echo off
rem DeCombat: play on this PC with bots (docs/LOCAL_PLAY.md). The server, the bots and the game all run on this
rem machine, so your ping is that of your own PC. Nothing listens outside it.
rem
rem Usage: play_local.bat [bots 0-7] [options for the game, for example --windowed]
rem
rem Put this file next to DeCombat.exe, dc-lobby-server.exe, dc-dserver.exe and dc-botclient.exe, with your Combat
rem Arms folder (the one with Engine.exe and Game) beside them, or set CA_ROM to that folder. In a source checkout
rem copy it into target\release: dc-client.exe is used when there is no DeCombat.exe.
setlocal EnableExtensions

rem ---- settings you may change ----------------------------------------------------------------------------------
rem Bots when no number is given, 0 to 7.
set "BOTS=5"
rem How the bots play: --skill 0..100 or lo-hi (30-65 is an average player), --style classic or human.
set "BOT_OPTIONS=--skill 30-65"
rem More options of dc-lobby-server, for example --start-gp 500000 (the GP of a new character).
set "SERVER_OPTIONS="
rem ---------------------------------------------------------------------------------------------------------------

set "HERE=%~dp0"
set "DATA=%HERE%data"
set "ADMIN=127.0.0.1:10090"
set "GAME=%HERE%DeCombat.exe"
if not exist "%GAME%" set "GAME=%HERE%dc-client.exe"
set "LOBBY=%HERE%dc-lobby-server.exe"
set "BOT=%HERE%dc-botclient.exe"

if not exist "%GAME%" echo DeCombat.exe is not in %HERE%& goto :fail
if not exist "%LOBBY%" echo dc-lobby-server.exe is not in %HERE%: docs/LOCAL_PLAY.md says where it comes from.& goto :fail
if not exist "%HERE%dc-dserver.exe" echo dc-dserver.exe is not in %HERE%: docs/LOCAL_PLAY.md says where it comes from.& goto :fail

set "ROM=%CA_ROM%"
if defined ROM goto :have_rom
for /d %%D in ("%HERE%*") do (
  if exist "%%~fD\Game\" if exist "%%~fD\Engine.exe" if not defined ROM set "ROM=%%~fD"
)
:have_rom
if not defined ROM echo Put your Combat Arms folder, the one with Engine.exe and Game, next to this file, then start it again.& goto :fail
if not exist "%ROM%\Game\" echo %ROM% has no Game folder: it is not a Combat Arms client folder.& goto :fail

rem a first argument 0..7 is the number of bots; everything else goes to the game
set "GAME_OPTIONS=%*"
if "%~1"=="" goto :args_done
echo %~1| findstr /r "^[0-9][0-9]*$" >nul
if errorlevel 1 goto :args_done
echo %~1| findstr /r "^[0-7]$" >nul
if errorlevel 1 echo Usage: play_local.bat [bots 0-7] [options for the game]. For more than 7 bots see docs/LOCAL_PLAY.md.& goto :fail
set "BOTS=%~1"
set "GAME_OPTIONS="
for /f "usebackq tokens=1*" %%A in ('%*') do set "GAME_OPTIONS=%%B"
:args_done

if not exist "%DATA%" mkdir "%DATA%"
set "CA_ROM=%ROM%"
set "DC_PATHS__ROM=%ROM%"
rem 30 ticks a second, as the project's public servers run (the built-in 10 feels slow)
if not defined DC_DSERVER__TICK_HZ set "DC_DSERVER__TICK_HZ=30"
rem lets you add bot groups on the server's own page as well: http://127.0.0.1:10090/ops, Bots
if not defined DC_BOTS__MANAGED set "DC_BOTS__MANAGED=true"

set "STARTED="
curl -s -m 2 http://%ADMIN%/status >nul 2>&1
if not errorlevel 1 echo A DeCombat server already runs on this PC: using it.& goto :server_up
echo Starting the server (its window is minimised) ...
start "DeCombat local server" /min /d "%HERE%." "%LOBBY%" --dserver --admin %ADMIN% --log "%DATA%\lobby.log" %SERVER_OPTIONS%
set "STARTED=1"
set /a TRIES=0
:wait_server
ping -n 2 127.0.0.1 >nul
curl -s -m 2 http://%ADMIN%/status >nul 2>&1
if not errorlevel 1 goto :server_up
tasklist /fi "imagename eq dc-lobby-server.exe" 2>nul | findstr /i /c:"dc-lobby-server.exe" >nul
if errorlevel 1 goto :server_failed
set /a TRIES+=1
if %TRIES% lss 20 goto :wait_server
:server_failed
echo.
echo The server did not start. Its own check says why in a WARN or FAIL row, and its log is %DATA%\lobby.log:
echo.
"%LOBBY%" doctor
goto :fail
:server_up

set "BOTS_STARTED="
if "%BOTS%"=="0" goto :bots_done
if not exist "%BOT%" echo dc-botclient.exe is not in %HERE%: no bots. It is in the bots zip of the release.& goto :bots_done
echo Starting %BOTS% bots (their window is minimised) ...
start "DeCombat local bots" /min /d "%HERE%." "%BOT%" swarm --server 127.0.0.1 --rom "%ROM%" --count %BOTS% --dir "%DATA%\bots" %BOT_OPTIONS%
set "BOTS_STARTED=1"
:bots_done

echo.
echo Starting the game. On the login screen type any name and any password: the first login makes the account.
echo Make your character, pick the server and a channel, create a room and press Start: the bots come in.
echo Closing the game ends the bots and the server.
"%GAME%" --menu lobby --lobby 127.0.0.1:10000 --rom "%ROM%" %GAME_OPTIONS% >"%DATA%\game.log" 2>&1
set "CODE=%ERRORLEVEL%"

if defined BOTS_STARTED "%BOT%" swarm stop --dir "%DATA%\bots" >nul 2>&1
if defined STARTED curl -s -m 5 -X POST http://%ADMIN%/stop >nul 2>&1
if "%CODE%"=="0" goto :done
echo The game ended with code %CODE%. Its log is %DATA%\game.log
pause
:done
endlocal & exit /b %CODE%

:fail
pause
endlocal & exit /b 2
