# Apple Silicon validation build

This opt-in build runs Qwen 3.5 4B (4-bit) through Swift MLX and Metal. It does not use Apple Intelligence, Apple's system model, a Python runtime or a local HTTP server for chat inference. Foundry libraries are still packaged. Release packaging uses the same worker and requires Apple signing and notarization. The app downloads missing snapshot files on first launch. Manual installation below can prepopulate the cache.

## Reproduce locally

Use Apple Silicon, Xcode with the Metal toolchain, the repository's Tauri build prerequisites and the pinned Rust toolchain. The Swift target declares macOS 26 as its minimum. That deployment target alone does not establish OS compatibility. Start in the repository root.

1. Review the [pinned snapshot](https://huggingface.co/mlx-community/Qwen3.5-4B-4bit/tree/0e7ffd5c629ef7719d4cbc04069232580bfa9d9c). Run `bash mac-mlx/install-model.sh` to download it, or pass a local snapshot directory as the sole argument. The script verifies seven SHA-256 hashes before moving the staged files into `~/Library/Application Support/Plugable Chat/Models/Qwen3.5-4B-4bit`. It verifies an existing install without replacing it.
2. Build the worker and the Tauri debug app. The following commands are for local validation with ad hoc signing.

```bash
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
export RUSTUP_TOOLCHAIN=1.94.1
derived=$(mktemp -d)
(
  cd mac-mlx &&
  swift package --force-resolved-versions resolve &&
  xcodebuild -scheme PlugableMLX -configuration Release \
    -destination platform=macOS,arch=arm64 -derivedDataPath "$derived" \
    -clonedSourcePackagesDirPath "$PWD/.build" -disableAutomaticPackageResolution -skipPackageUpdates
)
export PLUGABLE_CHAT_GIT_SHA=$(git rev-parse HEAD)
npx vite build
APPLE_SIGNING_IDENTITY=- node node_modules/@tauri-apps/cli/tauri.js build --debug \
  --bundles app --config '{"build":{"beforeBuildCommand":""}}'
app="$HOME/Applications/Plugable Chat MLX $(git rev-parse --short HEAD).app"
bash mac-mlx/stage-app.sh target/debug/bundle/macos/plugable-chat.app \
  "$derived/Build/Products/Release" "$app"
```

3. Use a fresh destination. The staging script refuses to overwrite an installed app. For disk image testing, stage in a fresh folder, create an image with `hdiutil create -srcfolder`, mount it read-only, copy the app to Applications and verify with `codesign --verify --deep --strict`. Record the hashes again after installation.
4. Run the installed executable with isolated profiles. The MCP test needs the repository's built `target/debug/mcp-test-server`. It grants automatic approval only in that throwaway local fixture configuration. A verified FastEmbed directory can be supplied in `PLUGABLE_JOURNEY_EMBEDDING_CACHE` to avoid repeated downloads. This does not test first-time downloads.

```bash
bin="$app/Contents/MacOS/plugable-chat"
model=mlx-qwen3.5-4b
for suite in smoke continuity quality Chicago; do
  node scripts/ci/desktop-journeys.mjs "$bin" "$suite" "$model" || exit 1
done
node scripts/ci/desktop-mlx-mcp.mjs "$bin"
sha=$(shasum -a 256 "$bin" | awk '{print $1}')
timeout -k 30 10800 caffeinate -i node scripts/ci/desktop-endurance.mjs "$bin" "$model" "$sha"
```

## Boundaries

- With the helper present the Mac app defaults to MLX. An explicit Foundry model selects the comparison provider at launch. Remove the separate test app to return to the ordinary build. Test profiles and downloaded weights are separate from the bundle.
- The managed worker loads the local snapshot, limits input to 16,384 tokens, streams generated text and discards reasoning events. Cancellation stops the process. The next request starts a clean worker. Long generations can still hit a token or time limit.
- Rust recognizes a limited grammar of exact decimal operations, discounts, pack sizes and inventory changes. It declines ambiguous, overflowing or inexact calculations. A model answer outside this grammar is unverified.
- The optimized SQL path is for aggregate requests on the selected Chicago sample alone. The model receives its schema and category spellings. The existing query path executes the SQL. Small successful results are rendered directly. The evidence shows what the query returned. It cannot prove the query matched the user's intent.
- The native driver launches hidden app processes, records actual replies and checks tool evidence. Endurance repeats launches using fresh profiles. It does not test a single two-hour resident worker, sleep, the entire visible UI, customer databases, live OAuth or distribution signatures.
