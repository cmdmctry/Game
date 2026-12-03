@echo off
rem Build EMBERFALL.exe (run this ON Windows; PyInstaller cannot cross-compile)
python -m pip install --upgrade pip pyinstaller pygame-ce numpy || goto :err
python -m PyInstaller --clean --noconfirm --windowed --name EMBERFALL --onedir --collect-submodules ember game.py || goto :err
echo.
echo Done! Launch the game from dist\EMBERFALL\EMBERFALL.exe
pause & exit /b 0
:err
echo Build failed - see messages above.
pause & exit /b 1
