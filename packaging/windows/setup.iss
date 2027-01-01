; FramePlayerX's setup program for Windows, made with Inno Setup 6.7
; (https://jrsoftware.org/isinfo.php). tools/windows-setup.sh runs it:
;
;   ISCC /DStage=<folder with the package> /DVersion=1.2.3-beta.4 /DNumbers=1.2.3 setup.iss
;
; It installs for the current user, in a folder the in-app updates can write
; to. Those leave the uninstaller there alone.

; Another folder's name here keeps a trial of the uninstaller off the real one.
#ifndef Data
  #define Data "frameplayerx"
#endif

[Setup]
AppId=FramePlayerX
AppName=FramePlayerX
; No AppVersion: Windows would go on listing it after an in-app update.
AppVerName=FramePlayerX
AppPublisher=FramePlayerX
AppPublisherURL=https://frameplayerx.org.uk
AppSupportURL=https://frameplayerx.org.uk/guide
VersionInfoVersion={#Numbers}
; The same as the programs', which SignPath asks for.
VersionInfoProductTextVersion={#Version}
DefaultDirName={autopf}\FramePlayerX
PrivilegesRequired=lowest
MinVersion=10.0
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableDirPage=yes
DisableProgramGroupPage=yes
RestartApplications=no
ShowLanguageDialog=auto
WizardStyle=modern dynamic
WizardImageFile=..\..\assets\windows\setup.png
WizardImageFileDynamicDark=..\..\assets\windows\setup.png
WizardSmallImageFile=..\..\assets\steam\icon.png
WizardSmallImageFileDynamicDark=..\..\assets\steam\icon.png
SetupIconFile=..\..\assets\windows\frameplayerx.ico
UninstallDisplayIcon={app}\frameplayerx.exe
UninstallDisplayName=FramePlayerX
SolidCompression=yes
; Packed on four threads, which takes half as long.
LZMAUseSeparateProcess=yes
LZMANumBlockThreads=4

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "pl"; MessagesFile: "compiler:Languages\Polish.isl"
; From Inno Setup's own sources, as its compiler comes without these two.
Name: "zhCN"; MessagesFile: "ChineseSimplified.isl"
Name: "zhTW"; MessagesFile: "ChineseTraditional.isl"

[InstallDelete]
; The version before may have had others.
Type: files; Name: "{app}\*.dll"
Type: files; Name: "{app}\zipdepth_*"
Type: filesandordirs; Name: "{app}\licenses"

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\FramePlayerX"; Filename: "{app}\frameplayerx.exe"; WorkingDir: "{app}"

[Run]
Filename: "{app}\frameplayerx.exe"; Description: "{cm:LaunchProgram,FramePlayerX}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; What in-app updates brought and kept.
Type: files; Name: "{app}\*.dll"
Type: files; Name: "{app}\zipdepth_*"
Type: filesandordirs; Name: "{app}\licenses"
Type: filesandordirs; Name: "{app}.old"
Type: filesandordirs; Name: "{app}.new"

[CustomMessages]
en.DeleteData=Also delete your FramePlayerX settings, sources, watch history and downloads?%n%nChoose No if you have another copy of FramePlayerX installed or plan to install it again, as every copy uses the same ones.%n%nYour own videos stay where they are.
de.DeleteData=Auch Ihre Einstellungen, Quellen, den Verlauf und die Downloads von FramePlayerX löschen?%n%nWählen Sie Nein, wenn Sie noch eine andere Kopie von FramePlayerX installiert haben oder es wieder installieren möchten, denn alle Kopien verwenden dieselben Daten.%n%nIhre eigenen Videos bleiben, wo sie sind.
es.DeleteData=¿Eliminar también los ajustes, las fuentes, el historial y las descargas de FramePlayerX?%n%nElija No si tiene otra copia de FramePlayerX instalada o piensa volver a instalarlo, ya que todas las copias usan los mismos datos.%n%nSus propios vídeos se quedan donde están.
fr.DeleteData=Supprimer aussi les paramètres, les sources, l’historique et les téléchargements de FramePlayerX ?%n%nChoisissez Non si une autre copie de FramePlayerX est installée ou si vous comptez le réinstaller, car toutes les copies utilisent les mêmes données.%n%nVos propres vidéos restent où elles sont.
ja.DeleteData=FramePlayerX の設定、ソース、視聴履歴、ダウンロードも削除しますか？%n%nFramePlayerX を別の場所にもインストールしている場合や、再インストールする予定がある場合は、「いいえ」を選んでください。どの FramePlayerX も同じ設定やデータを使います。%n%nご自身の動画はそのまま残ります。
pl.DeleteData=Usunąć też ustawienia, źródła, historię oglądania i pobrane pliki FramePlayerX?%n%nWybierz Nie, jeśli masz zainstalowaną inną kopię FramePlayerX lub zamierzasz zainstalować go ponownie, bo wszystkie kopie używają tych samych danych.%n%nTwoje własne filmy zostaną na miejscu.
zhCN.DeleteData=是否同时删除 FramePlayerX 的设置、来源、观看记录和下载内容？%n%n如果还安装了另一份 FramePlayerX，或打算重新安装，请选择“否”，因为每一份都使用相同的设置和数据。%n%n你自己的视频会保留在原处。
zhTW.DeleteData=是否一併刪除 FramePlayerX 的設定、來源、觀看記錄和下載內容？%n%n如果還安裝了另一份 FramePlayerX，或打算重新安裝，請選擇「否」，因為每一份都使用相同的設定和資料。%n%n您自己的影片會保留在原處。

[Code]
// Windows lets nobody write to the file of a running program.
function IsRunning: Boolean;
var
  Exe: String;
begin
  Exe := ExpandConstant('{app}\frameplayerx.exe');
  Result := False;
  if FileExists(Exe) then
    try
      TFileStream.Create(Exe, fmOpenReadWrite).Free;
    except
      Result := True;
    end;
end;

function InitializeUninstall: Boolean;
begin
  Result := True;
  while Result and IsRunning do
    Result := SuppressibleMsgBox(
      FmtMessage(SetupMessage(msgUninstallAppRunningError), ['FramePlayerX']),
      mbError, MB_OKCANCEL, IDCANCEL) = IDOK;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep <> usPostUninstall then
    Exit;
  if SuppressibleMsgBox(CustomMessage('DeleteData'), mbConfirmation,
    MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
  begin
    DelTree(ExpandConstant('{userappdata}\{#Data}'), True, True, True);
    DelTree(ExpandConstant('{localappdata}\{#Data}'), True, True, True);
  end;
end;
