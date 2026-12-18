# Plugable Chat 1.0 Mac model decision

Updated 2026-12-18 Pacific. **Prototype Qwen 3.5 4B on MLX with separate handling for SQL and arithmetic. Keep the release blocked.** Phi-4 Mini did not qualify as an automatic fallback. No production model, installer or signing settings changed.

## Decisions

- Keep Microsoft Foundry Local on Windows with the existing NVIDIA release gate. Keep Linux as a preview.
- On Apple Silicon, test a Swift MLX provider through [Apple Foundation Models](https://developer.apple.com/foundation-models-framework/) on macOS 27. The [MLX adapter](https://github.com/ml-explore/mlx-swift-lm/blob/main/Libraries/MLXFoundationModels/README.md) needs the 27 SDK. Evaluate direct Swift MLX on macOS 26 before promising support. Test availability with Apple Intelligence disabled. Keep Mac Foundry available for comparison until the replacement qualifies.
- Treat Apple's system model as a separate candidate for lightweight tasks on eligible machines. Do not silently switch models, use cloud inference, or claim that downloaded Qwen weights are part of Apple Intelligence.
- Keep data access, approvals, history, search and verification in Rust. Give the model scoped schema information, execute validated queries once, and show the returned rows with a source link. Use application code for numeric operations. An explanation can accompany verified results but must never delay or replace them.
- Keep the original [release gates](1.0-validation.md). No standalone benchmark qualifies the packaged application.

## Measured evidence

[Aggregate records and hashes](2026-12-18-mlx-metrics.json) from [repository revision 7638ae2](https://github.com/PlugableTechnologies/plugable-chat/commit/7638ae2d68dbb240c614f94e2dad115c0eed255c). Mac M5 Max, 128 GiB unified memory, macOS 27.4, Python 3.12.13, MLX and Metal 0.33.0, mlx-lm 0.32.2. Verified [Qwen weights](https://huggingface.co/mlx-community/Qwen3.5-4B-4bit/tree/0e7ffd5c629ef7719d4cbc04069232580bfa9d9c) and [Phi weights](https://huggingface.co/mlx-community/Phi-4-mini-instruct-4bit/tree/ac1c269cb4222a4e136a3d09edad301056c1f36a) against the repository hashes. Loaded from local files with Hub access disabled and without remote Python code.

Each column below is a separate sustained run with one model resident. Completed turns include failed attempts. Counts are correct answers divided by attempts, with repeated fixtures rather than unique questions. Timings cover the full turn, including tools. Memory is peak MLX allocation in decimal GB, excluding other app and OS memory.

| Measure | Qwen reasoning (q3) | Phi (p3) | Qwen split path (q6) |
|---|---:|---:|---:|
| Elapsed seconds | 7,293.8 | 7,267.0 | 7,370.3 |
| Attempted turns | 626 | 12,788 | 1,529 |
| Peak MLX GB | 3.22 | 3.04 | 3.41 |
| Smoke | 5/5 | 87/92 | 11/11 |
| Ten-turn continuity | 90/90 | 1,639/1,840 | 220/220 |
| Synthetic quality | 443/450 | 4,066/9,200 | 1,073/1,100 |
| Full quality batches passing | 4/9 | 0/184 | 4/22 |
| Local MCP | 18/18 | 274/368 | 44/44 |
| Chicago | 18/63 | 863/1,288 | 154/154 |
| Median Chicago seconds | 70.786 | 0.840 | 0.516 |
| Turns hitting output limit | 50 | 66 | 26 |

No process crashed or exceeded the 180-second turn watchdog. **All three configurations failed acceptance.** Each quality batch requires 50 valid responses, at least 48 correct, and no tools. A capped generation fails completeness. In q6, 26 turns reached the 4,096-token ceiling, all on multiplication and discount tasks. One additional response missed the expected answer. The repeated set does not establish representative real-world accuracy.

### Why the database result changed

With reasoning on, q3 capped 35 times after a successful query and eight times before executing one. A correct tool result can still support an incorrect answer if the model filters the wrong category. Both models generated case-sensitive comparisons that missed stored values during exploration.

| Exploratory configuration | Chicago | Finding |
|---|---:|---|
| q1 / p1, greedy, thinking disabled, 512 tokens, generated prose | Qwen 5/7, Phi 4/7 | Synthetic quality 38/50 and 23/50 |
| q2, Qwen greedy reasoning, 4,096 tokens | 3/7 | Synthetic quality 48/50, two capped turns |
| q4 / p4, greedy query, direct rows and case guidance | Qwen 18/21, Phi 15/21 | A missing category match still failed |
| q5 / p5, add actual category vocabulary and count guidance | Qwen 21/21, Phi 18/21 | Phi repeatedly invented location_month_name |

The q6 run used the q5 SQL path in a mixed workload. The model saw the schema and distinct primary type values, with no expected answers supplied. It generated a single SELECT. The harness enforced a read-only connection, restricted SQLite operations and functions, a three-second query budget and a maximum of 20 returned rows. It rendered column names and values directly. Review confirmed each of the seven expected query patterns was generated 22 times. The slowest Chicago turn took 0.961 seconds. This is a combined prompt, decoding and rendering change. Test unseen schemas before generalizing. Only expose vetted low-cardinality categories from selected sources.

### Test boundaries

- The Python harness used the [existing questions and evaluator](../scripts/ci/desktop-journeys.mjs) and the app's default instructions for simple chat. It retained history for continuity and reset it for independent questions. It rebuilt the 227,299-row read-only SQLite fixture from the repository CSV and schema. It used the reference values only for scoring.
- q3 and p3 used temperature 0.6, top-p 0.95, top-k 20, initial seed 42 and up to 4,096 generated tokens per call. Qwen reasoning was enabled. q6 used those settings except for SQL generation, which used greedy decoding, thinking disabled and a 512-token limit.
- Each run repeated smoke, continuity, quality, MCP, Chicago, continuity, Chicago, MCP and quality for at least two hours. No retries. Unlike the [installed driver](../scripts/ci/desktop-endurance.mjs), these trials continued after incorrect answers to measure stability. No restart, sleep, native cancellation, UI or Swift bridge evidence is implied.
- The local MCP probe launched the repository test server over stdio, discovered tools and prompted for JSON. It allowed only exact echo and multiplication requests, then checked execution and the final response. This did not test native provider tool calling. Five Playwright MCP checks passed separately using a simulated backend. Installed approval, OAuth and network recovery remain required.

## Upgrade candidates

Keep the 4B class as the initial memory target. The checked MLX 4-bit repositories list [Qwen3.8-27B at 16.1 GB](https://huggingface.co/mlx-community/Qwen3.8-27B-4bit/tree/main), [Qwen3.8-Flash-Next at 112 GB](https://huggingface.co/mlx-community/Qwen3.8-Flash-Next-4bit/tree/main) and [Qwen4-35B-A3B at 32.2 GB](https://huggingface.co/mlx-community/Qwen4-35B-A3B-4bit/tree/main), versus 3.06 GB for Qwen3.5-4B. These are download sizes. Active parameters per token do not measure resident memory. No same-size official replacement was found. The [community 4B distillation](https://huggingface.co/empero-ai/Qwen3.8-4B-Distill) uses a Qwen3.5 student. Keep it outside the default catalog pending provenance, license and full local evaluation. No newer weights were installed or benchmarked.

## Implementation and exit checks

1. Introduce provider-neutral generation and cancellation above the Foundry backend. Verify streaming, stop, retry, offline startup and history restoration in a signed Mac test build. Confirm existing Windows behavior is unchanged.
2. Implement the split query path in Rust with scoped schema discovery, validated read-only calls and immediate result rendering. Add held-out datasets, unusual capitalization, joins, empty results, malformed queries and rejected writes. Require seven of seven Chicago answers with matching tool evidence and no invented values.
3. Add bounded structured extraction and deterministic arithmetic with explicit units. Preserve the original tool-free test as a diagnostic. Score a separate application-level set with verified tool evidence, no missing responses, at least 95% correct and zero fabricated results. Complete three consecutive clean runs without retries.
4. Verify native MCP selection, rejection, exactly-once execution, credential storage, live sign-in and interrupted connections using controlled fixtures. Never retry an uncertain action.
5. Test smaller-memory Macs, OS availability, token budgets, model download integrity and interrupted setup. Run both providers through installed app journeys, two-hour endurance, sleep and restart on the exact candidate. Keep Windows GPU, signing, notarization, usability and independent release review as separate gates. If a provider misses them, retain the comparison build and withhold stable status.
