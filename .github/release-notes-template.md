## Download

Pick your computer from the **Assets** list below.

| Your computer | Download this file | Status |
|---|---|---|
| Windows 10 or 11 (64-bit) | `plugable-chat_<version>_x64-setup.exe` | Check for the LEANCODE, INC. signature. GPU testing used an NVIDIA A10G. |
| Windows, managed by IT | `plugable-chat_<version>_x64_en-US.msi` | For managed deployment. Test in your environment before rollout. |
| Linux preview (any distribution) | `plugable-chat_<version>_amd64.AppImage` | Built and signed in CI; not yet run-tested |
| Linux preview (Debian/Ubuntu or Fedora/RHEL) | `.deb` or `.rpm` | Built and signed in CI; not yet run-tested |
| macOS 26 or later (Apple Silicon) | `plugable-chat_<version>_aarch64.dmg` | Drag Plugable Chat to Applications. The first launch downloads about 3.1 GB of Qwen model files. |

**Windows needs an NVIDIA RTX graphics card of the Ampere generation or newer** (RTX 30-series or later). Older cards such as
the Tesla T4 or RTX 20-series are not supported. Plan for about 6 GB of free disk space and an internet connection the first
time you start the app.

**Check your download.** On Windows, right-click the file, choose *Properties*, then the *Digital Signatures* tab. The signer
should read *LEANCODE, INC.* with a timestamp. Checksum files are in the Assets list (`SHA256SUMS-windows.txt`, `SHA256SUMS-macos.txt`, `SHA256SUMS`).

**Which build is this?** The title bar and *Settings* (bottom of the window) show the release and the exact commit, for example `v0.1.0-rc12 (a1b2c3d)`. The installer file name carries the same release. Please include it when you report a problem; *Copy details for support* adds it for you.

Windows may omit the release candidate suffix in Installed apps. Check the title bar or Settings for the full version and commit.

**Please do not set `PLUGABLE_FOUNDRY_BACKEND`.** It was a test switch for an older build. If it is set and the `foundry` command-line tool is not installed, the app now uses its built-in engine instead.

**How to use the app:** see the [user guide](https://github.com/PlugableTechnologies/plugable-chat/blob/main/docs/user-guide.md).

## Known limitations

- **Windows can take several minutes to start.** At each launch the AI engine re-checks about 2.4 GB of graphics files. On our test machine's slow disk this took up to 8 minutes. We have not measured it on consumer PCs.
- **Very long answers may stop early.** If that happens, ask for a shorter section.
- **Linux is a preview** and has not been run-tested.

## What changed

- **Windows: replies during a network drop.** Fixed ordinary answers being cancelled after about five minutes. In our test, a reply finished through a 30-second disconnect and the chat was still there after a restart.
- **Windows: long writing on slow disks.** The writing step now loads its graphics files faster, to avoid running out of setup time.
- **Mac:** lower peak GPU memory use on Apple Silicon.
- **Security:** updated the Markdown parser to address [GHSA-wp8c-jm64-5g84](https://github.com/advisories/GHSA-wp8c-jm64-5g84).

Local answers can still take several minutes on Windows.
