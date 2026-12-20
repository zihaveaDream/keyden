<div align="center">

<img src="app-icon.png" alt="keyden" width="76" height="76" />

# keyden

**A lightweight OTP authenticator for Windows · Offline codes · Portable ZIP**

A two-factor authenticator that lives in your Windows system tray. Bring it up, find your account, and copy your code without breaking your flow.

**English** · [简体中文](README.zh-CN.md)

[![Version](https://img.shields.io/badge/version-v0.1.0-5856D6?style=flat-square)](crates/keyden-app/Cargo.toml)
[![Windows x64](https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D6?style=flat-square)](#quick-start)
[![License](https://img.shields.io/badge/License-MIT-green?style=flat-square)](LICENSE)

**[Download for Windows](https://github.com/zihaveaDream/keyden/releases)** · [Quick start](#quick-start) · [Scan a QR code](#scan-a-qr-code) · [Move from Google](#move-from-google-authenticator) · [Export and back up](#backup-and-migration) · [CLI](#cli) · [Build](#build-and-run)

</div>

keyden lives in the Windows system tray and generates time-based one-time passwords (TOTP) locally. Move your accounts from Google Authenticator or scan a setup QR code right on your desktop. The next time you sign in, you can copy the code without unlocking your phone or typing six digits by hand.

- **Fast to open, light on memory.** With 20 sample accounts on Windows 11, the panel reappeared from the tray in **2.86 ms** (median). Its private working set was **12.1 MiB** after it returned to the tray.
- **Portable and offline.** Extract the ZIP for both the desktop app and CLI. No Node.js or WebView2 installation is required. Generating codes works offline without a GitHub account.
- **Bring your accounts with you.** Scan from the clipboard, an image, or your screen. Back up accounts as JSON or export them as a list of OTP URLs. For a single account, save a QR code or copy its `otpauth://` URL.

<p align="center">
  <a href="assets/images/gpui-panel-light-en-v0.1.0.png"><img src="assets/images/gpui-panel-light-en-v0.1.0.png" alt="Light theme with four sample accounts grouped by issuer" width="270" /></a>
  <a href="assets/images/gpui-panel-dark-en-v0.1.0.png"><img src="assets/images/gpui-panel-dark-en-v0.1.0.png" alt="Dark theme with the window pinned above other apps" width="270" /></a>
</p>

## Quick start

For **Windows 10 version 1809 or later and Windows 11 (x64)**. Choose a package on [Releases](https://github.com/zihaveaDream/keyden/releases). The filenames below use v0.1.0.

| Choose | Download | Start |
|---|---|---|
| Portable ZIP for the CLI or a no-install setup | `keyden_0.1.0_portable_x64.zip` | Extract it and double-click `keyden.exe`. The CLI is `cli\keyden.exe`. |
| Installer for everyday use on one PC | `keyden_0.1.0_x64-setup.exe` | Follow the prompts and open keyden from the desktop or Start menu. The default folder is `%LOCALAPPDATA%\keyden`. |

**The app is portable; your vault stays with your Windows user.** Both editions share the same local vault by default. Quit the running instance from the tray before switching editions. Before moving to a new PC or reinstalling Windows, [export your accounts](#backup-and-migration). Copying the program folder alone leaves the secrets behind.

### Scan a QR code

When setting up two-step verification on a website, choose **Authenticator app** and leave the setup code visible. Click **+** at the bottom left of keyden and choose the source:

| Where the QR code is | What to do |
|---|---|
| Visible on your desktop | Keep the code in view and click **Screen**. Scanning stops at the first QR code found. |
| Among several codes, or in a small part of the page | Press `Win+Shift+S`, capture just that code with a small white margin, and click **Clipboard**. There's no need to save the screenshot. |
| In a file | Click **Image…** and choose a PNG, JPEG, BMP, WebP, or GIF. |

Check the issuer and account, then click **Add** and **Done**. Click the account row to copy the code, paste it into the website, and complete verification. Store the site's recovery codes somewhere safe.

If you have setup keys or `otpauth://totp/` URLs instead, paste one per line and click **Parse**. For manual entry, click the pencil at the top right. Match the provider's algorithm (SHA1, SHA256, or SHA512), digits (6, 7, or 8), and period (1–3,600 seconds). The defaults are 6 digits and 30 seconds.

### Move from Google Authenticator

Transfer several accounts at once instead of setting up each website again.

1. **Export on your phone.** In Google Authenticator, choose **Transfer accounts → Export accounts**. Verify your identity, select the accounts, and display the transfer QR code. Menu labels may vary by version.
2. **Open the transfer on your PC.** Securely transfer the QR image to your PC and select **+ → Image…**. If it's already visible on the desktop, use **Screen** or take a snip and choose **Clipboard**. If you already have an `otpauth-migration://` URL, paste it and click **Parse**.
3. **Review the accounts.** Choose **Add** or **Skip** for each item, or click **Add All**. keyden skips duplicate secrets. If Google shows several QR codes, import each separately and check the added, duplicate, and failed counts.
4. **Test a sign-in.** Keep your original authenticator and recovery codes until you've signed in successfully with keyden. Then remove temporary transfer images and clear the transfer data from clipboard history.

<p align="center">
  <a href="assets/images/gpui-add-en-v0.1.0.png"><img src="assets/images/gpui-add-en-v0.1.0.png" alt="Add Account with clipboard, image, and screen scanning" width="270" /></a>
  <a href="assets/images/gpui-migration-en-v0.1.0.png"><img src="assets/images/gpui-migration-en-v0.1.0.png" alt="Google transfer wizard reviewing the first of four accounts" width="270" /></a>
</p>

In this synthetic example, `1 / 4` means the first of four accounts is ready for review. keyden supports **TOTP** and skips counter-based **HOTP** entries in Google transfers. It reads images and text on your PC, so no webcam or Google sign-in is required.

## Screenshots

These Windows screenshots show keyden v0.1.0 with sample accounts. Group names and verification codes appear in bold. More views: [General settings](assets/images/gpui-general-en-v0.1.0.png) · [Account menu](assets/images/gpui-menu-en-v0.1.0.png) · [Data](assets/images/gpui-data-en-v0.1.0.png) · [Sync](assets/images/gpui-sync-en-v0.1.0.png).

## Features

### Find and organize accounts

| Task | How it works |
|---|---|
| Copy a code | Press `Ctrl+Shift+K` or click the tray icon. Search by issuer, account, or label. Click anywhere on a row or press `Enter` for the first visible result. The ring briefly turns into a check mark. |
| Check the time left | The ring shows the fraction of that account's refresh period remaining and changes color near expiry. keyden checks the time again when you copy. |
| Organize accounts | Right-click a row to edit, label, or pin it. Use the list button on the bottom toolbar to switch between grouped and flat views. Select manual sorting to drag accounts into place. |
| Search collapsed groups | Matching groups expand temporarily. Clearing the search restores the previous layout. Hiding an unpinned window also clears the search. |
| Customize the panel | Click the gear and open **Settings → General**. Select English or Simplified Chinese, choose a light or dark theme, or follow Windows. Adjust font size, sorting, launch at login, and the global shortcut. |

### Pin and move the window

- **Keep the panel on top.** Click the pin next to **+** to keep codes visible while switching apps. Click again to unpin. This resets when you quit keyden. Pinning an account from its context menu only affects the list.
- **Remember a position.** Drag the space around the search field or the middle of the bottom toolbar. The panel will reopen there. To follow the tray icon again, choose **Settings → General → Reset Window Position**.
- **Dock at an edge.** Drag toward the top, left, or right edge of the work area and release when the blue-violet handle appears. Hover over the handle to reveal the panel. It stays above ordinary windows while you hover, with keyboard focus in your current app. An unpinned panel retracts when the pointer leaves. Drag the panel away to undock.
- **Hide or quit.** Press `Esc` in the list or click the tray icon again to hide the panel. Right-click the tray icon to quit keyden.

## Backup and migration

> [!WARNING]
> **Setup and transfer QR codes, OTP URLs, and JSON and TXT exports contain long-lived secrets.** Anyone with a secret can generate future codes. Use encrypted storage and a trusted transfer method. Keep these materials out of chats, public issues, and online QR decoders.

### Move to a new device using a file

| Goal | Action | Result |
|---|---|---|
| Back up keyden or move between Windows and the original macOS app | **Settings → Data → Export JSON** | A vault file with account parameters, labels, and pin status. Use this format for keyden backups. |
| Move multiple accounts to a compatible authenticator | **Settings → Data → Export TXT** | One `otpauth://totp/` URL per line for exchanging TOTP settings. |
| Transfer one account | Right-click → **Download QR Code** or **Copy otpauth URL** | A 512 × 512 PNG in Downloads or a URL to paste into another authenticator. |

On the destination PC, select **Settings → Data → Import File…**. Use UTF-8 vault JSON, a JSON array of account objects, or a text file with one OTP URL per line. **File import skips duplicate secrets and adds new accounts without replacing your existing ones.** Check the list and test a code before retiring the old device.

### Sync with GitHub Gist

Local codes and file transfers work offline. Gist is optional for moving updates between devices. The Windows and original macOS apps use the same `keyden_vault.json` format.

> [!IMPORTANT]
> Gist stores **plaintext JSON**. Secret Gists are unlisted, but anyone with the link can read them. If you want secrets to stay local, use the encrypted local vault and protect your offline backups.

Create a [GitHub personal access token](https://github.com/settings/tokens) with the `gist` scope. In **Settings → Sync**, enter the token, click **Validate**, then **Save**.

| Scenario | Action and effect |
|---|---|
| First upload | With no Gist ID bound, **Push to Gist** creates a secret Gist and saves its ID. |
| Connect an existing backup | Enter the Gist ID, click **Bind**, then **Check Remote**. Back up any local-only accounts before choosing **Pull from Gist**. **Confirming replaces all local accounts with the remote vault.** |
| Ongoing backups | After binding, check **Auto sync after changes**. When enabled, keyden pushes about two seconds after a local save. Pull manually on other devices. |
| Changes on both devices | Pause automatic sync, export your local JSON, pull the remote vault, then import the local file. Review labels for accounts sharing a secret before pushing. |

A normal push checks for a newer remote vault, conflicting contents at the same version, and an empty local vault that would overwrite remote accounts. If the vaults match, the push completes without a write. **Force Push** skips these checks and overwrites the remote vault with the local copy.

During the current session, automatic pushes retry network failures, timeouts, and temporary server errors up to three times, waiting 5, 15, then 45 seconds. Newer edits take priority. Conflicts and permission errors stop retries. Manual pushes and force pushes require a new user action.

### Local data and upgrades

| Location | Contents |
|---|---|
| `%LOCALAPPDATA%\keyden` | Default program directory. The installer creates shortcuts on the desktop and in the Start menu. Account data is stored separately. |
| `%APPDATA%\keyden\vault.enc` | Account vault encrypted with AES-256-GCM. |
| `%APPDATA%\keyden\settings.json` | Theme, language, window size, hotkey, and other preferences. |
| `%APPDATA%\keyden\ui-state.json` | Collapsed issuer groups. If the file is absent, groups start expanded. |
| `%APPDATA%\keyden\window-position.json` | Monitor, relative position, and dock edge after you move the panel. Resetting the position removes this file. |
| Windows Credential Manager · `com.keyden.app` | The vault key (`encryption_key`) and, after sync setup, `github_token` and `gist_id`. |

**Upgrading from the old WebView version.** Quit the old app, then launch the new one under the same Windows user to reuse the vault, settings, and credentials. Groups start expanded if `ui-state.json` is missing. You can change the data directory with `KEYDEN_DATA_DIR`; the key stays in Windows Credential Manager.

AES-256-GCM protects the local vault without a separate master password. Programs with access to your Windows credentials and vault file may also be able to read account secrets. After reinstalling Windows or deleting `encryption_key`, the `vault.enc` file alone is insufficient to restore accounts.

## CLI

The portable ZIP includes a CLI that reads the same local vault, even when the tray app is closed. Open PowerShell in the extracted folder and substitute your issuer and account name:

```powershell
.\cli\keyden.exe help
.\cli\keyden.exe search GitHub
.\cli\keyden.exe get "GitHub:work@example.com"
.\cli\keyden.exe list
```

- With a single match, `get` writes just the code to standard output. Use `get GitHub` for a single GitHub account, or `issuer:account` to narrow the search. You can also right-click an account and select **Copy CLI Command**.
- `search` and `list` show names, codes, and seconds remaining. Queries are case-insensitive and support partial matches. `code` is an alias for `get`, and `ls` is an alias for `list`.
- If `get` finds multiple matches, it prints the candidates **and their codes** to standard error and exits with status 1. Keep this in mind when recording or sharing a terminal.

**Copy to the clipboard.** This example preserves leading zeros and only copies a successful result containing six to eight digits.

```powershell
$code = .\cli\keyden.exe get "GitHub:work@example.com"
if ($LASTEXITCODE -eq 0 -and $code -cmatch '^[0-9]{6,8}$') {
    Set-Clipboard -Value $code
}
```

## FAQ

**The shortcut does nothing.** Expand the Windows notification area and click the keyden icon. Under **Settings → General → Global Hotkey**, enable the shortcut or record a different one.

**The QR code isn't recognized.** Zoom in and press `Win+Shift+S` to capture a single code with its white border. Choose **Clipboard**. If the site provides a manual setup key, paste it and click **Parse**.

**Some accounts are missing after a transfer.** Import every transfer QR code and check the duplicate and failure counts. keyden skips repeated secrets and filters out HOTP entries in Google transfers. If the source app blocks screenshots, use the site's security settings to register a new authenticator.

**The site rejects my code.** Check the account and wait for a fresh code if necessary. Sync the Windows clock under **Time & language → Date & time**, then verify the algorithm, digits, and period against the provider's instructions.

## Build and run

These tools are for building from source. Neither download requires a development environment.

- Windows x64, PowerShell 7, and Rust 1.100.1 MSVC (Rust 2021 edition)
- Visual Studio with **Desktop development with C++** and a Windows SDK that includes `rc.exe` and `fxc.exe`
- Standalone NSIS 3.11 (`makensis.exe`) for the installer

The desktop app uses GPUI 0.3.0 and Win32. Building and running it requires neither Node.js nor WebView2. Run the commands below from the repository root.

### Isolated GPUI launch

Quit any running old keyden version via the tray before starting. With the Rust 1.100.1 MSVC toolchain and the Windows SDK `rc.exe` and `fxc.exe` configured, run in PowerShell 7:

```powershell
pwsh -NoProfile -File ./scripts/run-gpui-fixture.ps1 -Count 20 -Opaque -Hotkey Ctrl+Alt+F10
```

The [launcher](scripts/run-gpui-fixture.ps1) creates a separate synthetic vault under `.tmp/gpui-migration/` with in-memory credentials. Choose 0, 20, 200 or 1000 accounts. Use `-Hidden` for tray-only startup and `-Dark` for the dark theme. Omit `-Opaque` to let Windows settings determine the backdrop. Exit via the tray between runs.

### Checks and packaging

Run the following commands in order in PowerShell 7 from the repository root:

```powershell
$env:CARGO_INCREMENTAL='0'
New-Item -ItemType Directory -Force .tmp/gpui-migration | Out-Null
$env:TEMP = $env:TMP = (Resolve-Path .tmp/gpui-migration).Path
cargo fmt --all -- --check
cargo test --workspace --locked
cargo build --release --locked -p keyden-app -p keyden-cli
pwsh -NoProfile -File ./scripts/build-installer.ps1
pwsh -NoProfile -File ./scripts/build-portable.ps1
```

The [installer script](scripts/build-installer.ps1) and [portable packaging script](scripts/build-portable.ps1) use the release binaries built above and reject fixture binaries. If `makensis.exe` isn't on your `PATH`, pass its location to the installer script with `-MakeNsis`. Both scripts accept `-Force` to overwrite an existing output.

| Artifact | Initial output path |
|---|---|
| Desktop app | `target/release/keyden-app.exe` |
| CLI | `target/release/keyden.exe` |
| NSIS installer | `target/release/bundle/nsis/keyden_0.1.0_x64-setup.exe` |
| Portable ZIP | `target/release/bundle/portable/keyden_0.1.0_portable_x64.zip` |

The portable ZIP contains `keyden.exe` at the root (from the formal `keyden-app.exe`) and the CLI at `cli\keyden.exe`. For releases, move the installer and portable ZIP to the top level of `target/`. Compare their hashes before and after the move with `Get-FileHash -Algorithm SHA256`. **`cargo clean` removes the entire `target/` directory, including release packages.** See the [release guidelines](AGENTS.md#发布产物约定).

## Repository layout

- [crates/keyden-core](crates/keyden-core): TOTP, vault encryption, storage, import and export, QR codes, and Gist sync.
- [crates/keyden-cli](crates/keyden-cli): CLI entry point, account matching, and output.
- [crates/keyden-app](crates/keyden-app): GPUI desktop app and Win32 integration. The input control adapts the GPUI 0.3.0 example under [Apache-2.0](crates/keyden-app/LICENSE-APACHE).
- [scripts](scripts): GPUI isolated launch and release packaging scripts.
- [assets/images](assets/images): Windows screenshots in English and Simplified Chinese.

---

## Acknowledgments

Thank you to [tasselx](https://github.com/tasselx) for open-sourcing **[tasselx/Keyden](https://github.com/tasselx/Keyden)**, the original macOS menu bar authenticator. The Windows port follows its pop-up panel and click-to-copy design, account model, date encoding, Gist format, and CLI lookup conventions.

Released under the [MIT License](LICENSE).

<div align="center">
  Windows port · <strong>r3d</strong> &nbsp;|&nbsp; macOS original · <a href="https://github.com/tasselx/Keyden"><strong>tasselx/Keyden</strong></a>
</div>
