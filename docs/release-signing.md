# Release signing

Pushing a version tag builds, signs and publishes plugable-chat. This page says what
happens, who can approve it, and what to do when it breaks.

## Retrying a platform

Before tagging, require the [release evidence check](testing-ladder.md#selective-release-validation). For an unchanged tag and commit, use **Re-run failed jobs** on the same release run. Successful platforms keep their immutable artifact IDs. A missing or expired artifact requires rebuilding that platform. A changed workflow, build or signing input requires a newly reviewed build for the affected platform. Never transplant a signed package across tags or runs. The publish job takes the three exact IDs, checks the file names and checksums, verifies provenance against the release workflow, tag and commit and rechecks the Mac and Linux Sigstore bundles.

Inspect the installed packages before the separate publication review. Verify Windows Authenticode and publisher, Mac Developer ID, notarization, stapling and launch on physical Apple Silicon. Keep Linux labeled preview. Record the run, attempt, artifact IDs, digests and signing identities with the release. A successful development journey cannot authorize publication.

## What a release does

1. Push a tag from `main`: `v1.2.3`, or `v1.2.3-rc1` for a prerelease.
2. `verify-tag` checks the tag commit is on `main`. A tag on any other branch fails here,
   before anyone is asked to approve.
3. Both signing jobs wait for the [release-signing environment](https://github.com/PlugableTechnologies/plugable-chat/settings/environments/22981104566/edit). One manual approval from either `bernieplug` or `dnuzum` is required. On December 22, 2026, at the release owner’s request, self-review replaced the second-person requirement. A reviewer can approve a run they started. Signing and publication still require separate decisions. Administrator bypass is disabled. Only `main` and `v*` tags can deploy.
4. Windows signs and timestamps the executables and installers with the company EV certificate. That includes one program by another publisher, Google's database helper `toolbox.exe`: `scripts/sign-windows.mjs` signs only the exact file whose SHA-256 it lists. macOS builds the Apple Silicon MLX worker before signing. It signs nested code first, then notarizes and staples the app and disk image separately. Gatekeeper verifies the mounted app and image. Runners with Metal also run a ten-turn conversation. A missing GPU is reported as unverified.
5. `build-linux` builds `.deb`, `.rpm` and `.AppImage`. Linux has no Authenticode, so each
   file gets a Sigstore signature (`*.sigstore.json`), plus `SHA256SUMS`. No approval or
   stored key is needed.
6. Before approving the separate `publish` deployment, verify the signed Windows installers and the exact `macos-signed` artifact on a physical Apple Silicon Mac. Verify the DMG against SHA256SUMS-macos.txt, install it, and run the [installed scenarios](../mac-mlx/README.md) against that executable. Record hashes and results in the release ledger. Withhold approval for missing or failed evidence, including a missing on-device conversation. The approval publishes all three platforms.

Priority is Windows (primary), macOS (secondary), Linux (tertiary): the jobs and the release
notes list them in that order. All three builds record a GitHub build-provenance attestation, and
macOS and Linux files are renamed after the tag (`..._0.1.0-rc14_aarch64.dmg`) before they are
checksummed and signed, because those cover the name.

### macOS signing secrets

Add all six as **environment secrets** in [release-signing](https://github.com/PlugableTechnologies/plugable-chat/settings/environments/22981104566/edit). A missing value blocks publication. Do not put keys in issues, chat, repository files, shell history or logs. Use a trusted Mac with clipboard history and sharing disabled.

#### Certificate and private key

1. In Keychain Access, open **login → My Certificates**. Reuse a valid **Developer ID Application** identity for the distributing organization if it expands to show its private key. A downloaded certificate alone cannot sign.
2. If needed, use **Keychain Access → Certificate Assistant → Request a Certificate From a Certificate Authority**. Enter the work email and common name, leave the CA email blank, choose **Saved to disk**, and save the CSR. The Apple Developer Account Holder uses [Certificates](https://developer.apple.com/account/resources/certificates/list) → **+ → Developer ID Application**. Choose the current G2 profile, upload the CSR, download the certificate and open it on the Mac that made the CSR. [Apple instructions](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/)
3. Export the identity including its private key as a password-protected Personal Information Exchange (.p12) file. Save the export password in the company password manager. Add each secret below using **Add environment secret**.

| Name | Value |
| --- | --- |
| `APPLE_SIGNING_IDENTITY` | Exact certificate common name, including `Developer ID Application: ` and the team ID in parentheses. The runner requires exactly one valid match in the temporary keychain and signs by its fingerprint. Omit the hash and quotation marks from `security find-identity -v -p codesigning`. |
| `APPLE_CERTIFICATE_PASSWORD` | Password chosen for this .p12 export. |
| `APPLE_CERTIFICATE` | Single-line base64 of the .p12. On macOS use `base64 -i "/path/to/identity.p12" \| pbcopy` and paste directly into GitHub. |

#### App Store Connect team API key

The Account Holder requests API access if necessary. An Account Holder or Admin opens [Users and Access](https://appstoreconnect.apple.com/access/integrations/api) → **Integrations → App Store Connect API → Team Keys**. Generate a dedicated key named Plugable Chat notarization with **Developer** access. Team keys cover the team's apps. Download the private key once and vault it securely. An individual key does not fit this issuer-based workflow. [Apple team key guide](https://developer.apple.com/help/app-store-connect/get-started/app-store-connect-api/) and [Tauri signing guide](https://v2.tauri.app/distribute/sign/macos/)

| Name | Value |
| --- | --- |
| `APPLE_API_ISSUER` | Issuer ID (UUID) above the team keys. |
| `APPLE_API_KEY` | Key ID from the new key's row. |
| `APPLE_API_PRIVATE_KEY` | Entire original multiline .p8 text including BEGIN and END lines. Use `pbcopy < "/path/to/AuthKey_KEYID.p8"`. Do not base64 encode it. |

Clear the clipboard with `pbcopy < /dev/null`. Check only the six names in the environment. Never print their contents. Confirm the certificate and API key belong to the same Apple team. A successful upload alone does not verify the pair. Require Apple's acceptance, stapled tickets and a passing mounted-app check. If a key is lost, replace it through the team administrator and revoke the old one after confirming no other service uses it.

## Where the certificate lives

The private key never leaves DigiCert KeyLocker. The workflow asks KeyLocker to sign
(`smctl sign`) using a service user's API token and client certificate. Those, plus the
signing key alias and host, are stored in the `release-signing` Environment:

| Name | Kind |
|---|---|
| `SM_API_KEY` | secret |
| `SM_CLIENT_CERT_FILE_B64` | secret (base64 of the .p12) |
| `SM_CLIENT_CERT_PASSWORD` | secret |
| `SM_KEYPAIR_ALIAS` | secret |
| `SM_HOST` | secret |

Nobody sets these by hand. They are written by
`skills/core/scripts/ingest_digicert_signing_secrets.py` in the brix-cli repo, which also
keeps the backup copy in GCP Secret Manager. To rotate them, re-run that script.

The workflow exposes them only to the steps that sign, after `npm ci` and the dependency
compile, so package install scripts and dependency build scripts never see them.

## Checking a download

Windows (PowerShell): `pwsh scripts/verify-windows-signatures.ps1 -Path .\plugable-chat_1.2.3_x64-setup.exe`
Expect status Valid, signer `LEANCODE, INC.`, and a timestamp.

Linux:

```bash
sha256sum -c SHA256SUMS
cosign verify-blob --bundle plugable-chat_1.2.3_amd64.deb.sigstore.json \
  --certificate-identity-regexp 'https://github.com/PlugableTechnologies/plugable-chat/.github/workflows/release.yml@.*' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  plugable-chat_1.2.3_amd64.deb
gh attestation verify plugable-chat_1.2.3_amd64.deb --repo PlugableTechnologies/plugable-chat
```

## Trying it out

Run the **Signing smoke test** workflow (Actions tab, manual). It signs a trivial program
and verifies it, using the same approval and credentials as a release. Do this after any
credential change, and before the first real tag.

## Renewal

The certificate itself expires **2027-08-11**, and the EV organisation validation
(DigiCert org 2168851) runs until 2027-09-11. Start renewal 60 days before the certificate
expires (by mid-June 2027). The API token and client certificate should be rotated yearly.

## If signing stops working

- `smctl` reports an authorization error: the designated signer on the certificate may
  have changed (DigiCert allows only one), or the API token or client certificate expired.
  Ask a KeyLocker lead to check the certificate's signer in DigiCert ONE.
- Signature verifies but has no timestamp: the release job fails on purpose. Check the
  `smctl` version the DigiCert action installed.
- Never re-run a release job to "just get it out" with a step disabled. Fix and re-tag.

## Known issues found by the first CI and GPU-box runs (2026-09-29)

- **The release build needs the same fixes CI got:** Rust is pinned to 1.94.1 (`ethnum` does not compile on
  the newest stable), `protoc` is installed, and Linux needs `libprotobuf-dev` and `libgtk-3-dev`. These are
  already in `release.yml`.
- **The optimized release build may not fit in the 90-minute job limit.** A release-profile build of the app
  (fat LTO, one codegen unit, lancedb and datafusion) ran 77 minutes in CI without finishing. The `release.yml`
  Windows job has `timeout-minutes: 90`; raise it (GitHub allows up to 6 hours on hosted runners) or relax LTO
  (`lto = "thin"`, more codegen units) before cutting a release. This has not been changed.
- **Validate before signing.** Run the GPU validation ([gpu-validation.md](gpu-validation.md)) on the tagged
  commit first: the installed app, not just the unit tests, is what found the bugs that mattered.
