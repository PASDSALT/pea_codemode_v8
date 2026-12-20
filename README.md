# Pea.Codemode.V8

**Pea.Codemode.V8** is an embedded V8 JavaScript codemode runtime for [Pea](https://github.com/PASDSALT/pea) (Pat's Elixir Agent). It implements `Pea.Codemode.Runtime` with a small Rust host that embeds V8 directly through the `v8` crate (`152.2.0`, embedding V8 `15.2.124.1-rusty`), giving Pea full V8 JavaScript execution in a fresh isolate without requiring Deno or Node.js on the host.

When `Pea.Tool.Codemode` is enabled on a Pea session, the model can write a short async JavaScript script to call multiple Pea tools, filter or combine their results in code, and print or return only what matters—keeping bulky intermediate tool output out of the conversation context.

> **Note:** This repository ships no prebuilt binaries or V8 libraries. Building requires Rust and Cargo (`mix compile` compiles the Rust host into `priv/codemode-host` inside the built application, and the first build downloads a prebuilt static V8 archive from [rusty_v8 v152.2.0](https://github.com/denoland/rusty_v8/releases/tag/v152.2.0)). JavaScript scripts themselves run inside a bare V8 isolate with no host filesystem or network access, **but** any Pea tools you expose to scripts (`:shared` or `:exclusive`) still execute inside the session's `Pea.Env` with whatever permissions those tools have.

## Why this exists

In a standard tool-calling loop, inspecting a dozen files or chaining several tool calls forces multiple model round trips and dumps every raw intermediate result into the context window.

Pea's `Pea.Tool.Codemode` lets a model replace those round trips with one JavaScript snippet that calls `await tools.<name>(...)` (including `Promise.all` for parallel calls) and returns only the distilled result. `Pea.Codemode.V8` embeds V8 directly into a dedicated host binary so you get modern V8 JavaScript with clean protocol-level resource traps and no external JS runtime dependency:

- **Direct V8 isolate, no external JS daemon.** Each run launches a bare V8 isolate inside the compiled Rust host—no separate Deno or Node.js installation needed at runtime.
- **Minimal global surface.** The host removes globals such as `console` and `WebAssembly` before the Pea prelude runs (the prelude provides `console.log` and `tools.*`), leaving scripts with no filesystem, network, or subprocess APIs.
- **Clean protocol traps on limits.** Requests past `timeout_ms` return a `"timeout"` trap; exceeding the isolate's `memory_mb` heap limit returns an `"out of memory"` trap; deep recursion throws a catchable `RangeError`; closing stdin stops any running request and exits the host cleanly.

## How it works

### Components

- **`native/` (`pea-v8-host`)** — Small Rust host embedding V8 through `v8 = "152.2.0"` (plus `anyhow` and `serde_json`), compiled automatically during `mix compile` via `cargo build --release --locked` and installed at `priv/codemode-host` inside the built Elixir application. It speaks Pea's [codemode runtime protocol v1](https://github.com/PASDSALT/pea/blob/v0.1.0/guides/reference/codemode-runtime-protocol.md) over stdin/stdout and reports its engine version as `V8 <version>` (`V8 15.2.124.1-rusty` with crate `152.2.0`).
- **`Pea.Codemode.V8`** — Elixir module implementing `Pea.Codemode.Runtime` (`Pea.Codemode.V8.command/1`), returning the path to the built `priv/codemode-host` binary for `Pea.Codemode.Client` and `Pea.Tool.Codemode`.

### Scripts vs. the tools they invoke

Keep the two execution boundaries distinct:

- **Inside the script (V8 isolate):** JavaScript code runs in a bare V8 isolate with no filesystem, network, subprocess, or host environment access (globals such as `console` and `WebAssembly` are removed before Pea's prelude installs `console.log` and `tools.*`). Its only link to the outside world is `tools.*`.
- **Inside tool calls (Pea session's `Pea.Env`):** Whenever a script calls `await tools.read(...)` or another exposed tool, `Pea.Tool.Codemode` runs that tool on the Elixir side inside the session's `Pea.Env` (`Pea.Env.Local` on the host by default, or an isolated env driver). Expose only the tools you intend scripts to call (via `codemode: :on` / `:shared` or `codemode: :only` / `:exclusive`), and pair with an isolated `Pea.Env` when running untrusted work.

### Memory limits

The `memory_mb` limit passed by `Pea.Codemode.Client` applies to the **V8 isolate's heap**. Total OS process memory can exceed `memory_mb` because of the Rust host and V8 runtime overhead.

### Layout

```text
native/   Rust host (v8 crate 152.2.0 + codemode runtime protocol v1)
```

## Try it

### Prerequisites

Requires Elixir 1.20 or later, Erlang/OTP 29, and Rust with Cargo (verified on Linux x86-64 with Elixir 1.20.4, OTP 29, and Rust 1.98.1). Install Rust from [rustup.rs](https://rustup.rs). Mix locates `cargo` on `PATH` or in `~/.cargo/bin`. On a cold build cache, Cargo needs network access to fetch crates locked in `native/Cargo.lock` and download the prebuilt static V8 library from [rusty_v8 v152.2.0](https://github.com/denoland/rusty_v8/releases/tag/v152.2.0).

### Install

Add `:pea` and `:pea_codemode_v8` to your `mix.exs` dependencies:

```elixir
def deps do
  [
    {:pea, github: "PASDSALT/pea", tag: "v0.1.0"},
    {:pea_codemode_v8, github: "PASDSALT/pea_codemode_v8", tag: "v0.1.0"}
  ]
end
```

### Run the standalone offline example (no `llama-server` or API keys needed)

From a checkout of this repository, run [examples/offline.exs](https://github.com/PASDSALT/pea_codemode_v8/blob/v0.1.0/examples/offline.exs). It executes a JavaScript script through `Pea.Tool.Codemode` that calls `Pea.Tool.Read` on itself, prints its line count, and returns a boolean—making no model calls:

```sh
mix deps.get --check-locked
mix run examples/offline.exs
```

### Use in a Pea session

Pass `runtime: Pea.Codemode.V8` in a session's `:codemode` options and tag the tools scripts may call with `codemode: :on` (available to both the model and scripts) or `codemode: :only` (available to scripts only):

```elixir
{:ok, session} =
  Pea.start_session(
    model: Pea.Model.new(Pea.API.LlamaCpp, "qwen3-8b"),
    root: File.cwd!(),
    tools: [
      {Pea.Tool.Read, codemode: :on},
      {Pea.Tool.Bash, codemode: :only}
    ],
    codemode: [
      runtime: Pea.Codemode.V8,
      timeout_ms: 5_000,
      memory_mb: 64
    ]
  )
```

To inspect the installed host binary path in the built application, call `Pea.Codemode.V8.command/1`:

```elixir
{:ok, {executable, args}} = Pea.Codemode.V8.command([])
# executable: ".../priv/codemode-host"
# args:       []
```

See Pea's [How to batch tool calls with codemode](https://github.com/PASDSALT/pea/blob/v0.1.0/guides/howtos/how-to-batch-tool-calls-with-codemode.md) guide for full session usage and structured tool outputs.

### Run the test suite and checks

From a checkout of this repository:

```sh
mix test
mix check
cargo fmt --manifest-path native/Cargo.toml --check
```

- `mix test` runs 45 offline tests covering `Pea.Codemode.ConformanceTest` (protocol v1 compliance) and V8-specific limit, trap, and error-handling behavior.
- `mix check` runs formatting (`format --check-formatted`), strict compilation (`compile --warnings-as-errors`), `credo --strict`, ExDoc (`docs --warnings-as-errors`), `mix test`, and Dialyzer.

## License and dependencies

The [MIT License](https://github.com/PASDSALT/pea_codemode_v8/blob/v0.1.0/LICENSE) covers this repository's original Elixir and Rust code, tests, examples, and documentation.

Mix and Cargo fetch dependencies separately, each under its own license:

- **Elixir runtime:** [pea](https://github.com/PASDSALT/pea) (MIT, pinned at `v0.1.0`), along with Pea's Hex dependencies.
- **Elixir development and test:** [credo](https://hex.pm/packages/credo) (MIT), [dialyxir](https://hex.pm/packages/dialyxir) (Apache 2.0), and [ex_doc](https://hex.pm/packages/ex_doc) (Apache 2.0).
- **Rust host (`native/`):** `v8` (`152.2.0`, which downloads and links prebuilt V8 `15.2.124.1-rusty`), `anyhow`, and `serde_json` (plus their transitive crates), locked in `native/Cargo.lock`.
