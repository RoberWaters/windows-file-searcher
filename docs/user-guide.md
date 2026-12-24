# User guide

- [Installing and uninstalling](#installing-and-uninstalling)
- [Keyboard and mouse](#keyboard-and-mouse)
- [Preview](#preview)
- [Settings](#settings)
- [Filters](#filters)
- [Order](#order)
- [Inside documents](#inside-documents)
- [Other users of the computer](#other-users-of-the-computer)
- [If something does not work](#if-something-does-not-work)

## Installing and uninstalling

Download `buscador-setup-x64.exe` from the
[latest release](https://github.com/RoberWaters/windows-file-searcher/releases/latest) and
run it. It asks for administrator permission once.

It adds, and the uninstaller removes:

- the programs, in `C:\Program Files\Buscador`;
- a Windows service, `Buscador`, that keeps the index;
- a shortcut in the Start menu, and another one that opens the program when you sign in;
- one registry key, for the list of installed apps.

Your settings stay in `%LOCALAPPDATA%\Buscador`; when uninstalling you choose whether to
keep them. Running a newer installer updates the program and keeps the index and the
settings. If the new version does not start, the previous one is put back.

With `--quiet`, the installer asks nothing. The uninstaller also takes `--forget`, which
deletes the settings.

The installer is not signed, so Windows shows a warning the first time (*More info* → *Run
anyway*). Smart App Control, where it is on, may block it.

## Keyboard and mouse

| Key | Action |
|---|---|
| Alt+Space | Shows or hides the window; it can be changed |
| ↑ ↓ | Move through the results |
| Enter, double click | Opens the file, or goes into the folder |
| Click, Ctrl+Y | Shows the preview |
| Ctrl+Enter | Shows the file in Explorer |
| Tab | Completes the name; on a folder, goes into it |
| Backspace without text, Alt+← | Goes back |
| Alt+↑ | Goes up to the parent folder |
| Page Up, Page Down | Scroll the preview, or the list |
| Ctrl+C | Copies the path, or the selected text |
| Ctrl+, | Opens the settings |
| Esc | Closes the preview, clears the text and then hides the window |

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/calculator-dark.png">
  <img src="images/calculator-light.png" width="768" alt="A sum typed in the search bar with its result below">
</picture>

A sum such as `(1250+380)*1.16` shows its result, and Enter copies it. Without text, the
window shows your pinned folders and drives, and you can browse them.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/home-dark.png">
  <img src="images/home-light.png" width="768" alt="The window without text: pinned folders and drives">
</picture>

The interface is in English or Spanish, like Windows.

## Preview

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/preview-code-dark.png">
  <img src="images/preview-code-light.png" width="768" alt="The preview of a source file next to the results">
</picture>

It shows PDF pages, pictures, the first frame of a video, and the text of Office documents
and code. Files with nothing to show, and those that are only in the cloud, show their
icon: nothing is downloaded. A separate process with limited memory opens the files, so
that a damaged one cannot close the window.

## Settings

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/settings-dark.png">
  <img src="images/settings-light.png" width="768" alt="The settings panel">
</picture>

The gear at the right of the search bar opens them: shortcut, Win+S, opening at sign-in,
language, appearance, one or two clicks to open a file, preview, history, and searching
inside documents. Changes apply at once. They are kept in
`%LOCALAPPDATA%\Buscador\settings.txt`, which can also be edited by hand:

```
shortcut = ctrl+shift+f
theme = dark
language = en
win_s = yes
open_with = 1 click
preview = no
history = no
content = yes
content_folders = C:\Work; D:\Docs
```

`win_s` uses Win+S instead of Windows Search while the program is open. It changes nothing
in the system.

## Filters

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/filters-dark.png">
  <img src="images/filters-light.png" width="768" alt="Large pictures found with three filters">
</picture>

They can be combined with each other and with words. Quotes allow spaces. The names in
Spanish work too.

| Filter | Examples |
|---|---|
| `ext:` | `ext:pdf`, `ext:docx,xlsx`, `*.pdf` |
| `type:` | `document`, `image`, `audio`, `video`, `code`, `archive`, `folder`, `app` |
| `in:`, `folder:` | `in:downloads`, `in:"C:\My things"` |
| `size:` | `>10mb`, `<1gb`, `1mb..5mb`, `big`, `empty` |
| `date:` | `today`, `yesterday`, `week`, `month`, `2024`, `2024-05`, `>=2024-05-10`, `2022..2023` |
| `regex:` | `regex:^img_\d+`, on the name, ignoring case |
| `content:` | `content:contract`, `content:"rental contract"`, only inside documents |

With filters alone, the most recent comes first.

## Order

What counts first is how the name matches: exactly, its beginning, its initials, a word, a
part of it, or something similar. Applications go up; files in system, program or hidden
folders go down. What you open goes up according to how often and how recently; each time
loses half its weight in a month. This history is only in
`%LOCALAPPDATA%\Buscador\usage.txt`, and can be cleared or turned off in the settings.

## Inside documents

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/content-dark.png">
  <img src="images/content-light.png" width="768" alt="Documents that contain the words, with the sentence around them">
</picture>

It is off by default. Once turned on, from three letters on, the window also shows the
files that contain what you type, with that piece of text.

- **Folders:** your personal ones, except hidden files and what programs generate
  (`AppData`, `node_modules`, `target`…), and any you add.
- **Formats:** PDF, `.doc`, `.xls`, `.ppt` and `.rtf` with the readers that come with
  Windows; current Office files and OpenDocument with its own; text and code directly.
- **Not read:** files that are only in the cloud, and text files over 8 MB. Scanned PDFs
  have no text. In a spreadsheet it finds the words, not the numbers.
- **Privacy:** the index, in `%LOCALAPPDATA%\Buscador\content`, keeps an unencrypted copy
  of the text. The permissions of your personal folder protect it, so an administrator of
  the computer can read it. Turning the option off deletes it.

## Other users of the computer

Whoever installs the program is authorised to search. To add or remove others, from an
administrator console in the installation folder, with the SID that `whoami /user` shows
them:

```powershell
.\buscador-service authorize --user SID
.\buscador-service revoke --user SID
```

Each user sees only the files they could reach with Explorer. The
[security section](architecture.md#security) explains how.

## If something does not work

| What happens | What to do |
|---|---|
| Alt+Space does nothing | Another program may be using it. Open Buscador from the Start menu and choose another shortcut in the settings |
| "The search service isn't running" | Start `Buscador File Search` in the Services app of Windows. Its log is `C:\Program Files\Buscador\data\service.log`, readable by administrators |
| A file is missing | It may be on a network drive or ReFS, which are not indexed, or in a folder you have no permission to list |
| Nothing is found inside documents | Turn the option on in the settings. The first reading takes a few minutes |
