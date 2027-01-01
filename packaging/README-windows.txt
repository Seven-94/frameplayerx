FramePlayerX — a VR video player for the Valve Steam Frame and SteamVR
=====================================================================

Needs Windows 10 or 11, SteamVR, and a headset connected to the PC: a
Steam Frame through Steam Link, or another that works with SteamVR.

1. If you unzipped it, move this folder to where it can stay, such as
   C:\Users\<you>\AppData\Local\Programs. In-app updates need a folder you
   can write to, which Program Files isn't.
2. Run frameplayerx.exe. It starts SteamVR if it isn't running. To open a
   video straight away, drop it on frameplayerx.exe, or run:
   frameplayerx.exe VIDEO
   On a PC with two graphics chips it first asks which one to use.
3. Connect your headset to the PC if it isn't yet (for a Steam Frame, use
   Steam Link).

A small window opens on the PC. While it is in front, the PC's keyboard and
mouse control the player in the headset. Closing it closes the player.

Files
  frameplayerx.exe    the player
  *.dll               FFmpeg 7.1.1 + dav1d 1.5.3, libass 0.17.5 + FriBidi
                      1.0.18 (LGPL / BSD / ISC), see licenses\
  fpdepth.dll, zipdepth_*
                      what shows 2D videos in 3D: ncnn (BSD), and the model
                      it runs, ZipDepth (MIT)
  VERSION             installed version
  LICENSE, NOTICE     FramePlayerX itself: Apache License 2.0

Your data
  Settings:   %APPDATA%\frameplayerx\settings.json
  Sources:    %APPDATA%\frameplayerx\sources.json (passwords)
  Library:    %LOCALAPPDATA%\frameplayerx
  Log:        %LOCALAPPDATA%\frameplayerx\frameplayerx.log (last run: .log.old)

Videos on the PC are under On this device. Haptic scripts (.funscript) are
found next to a video or in %LOCALAPPDATA%\frameplayerx\Interactive.

User guide: https://frameplayerx.org.uk/guide
