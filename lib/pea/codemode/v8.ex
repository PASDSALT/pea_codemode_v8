defmodule Pea.Codemode.V8 do
  @moduledoc """
  Runs codemode scripts in a V8 isolate.

  The codemode runtime is `priv/codemode-host`, a Rust program `mix compile`
  builds with Cargo. It embeds V8 through the `v8` crate. It speaks codemode
  runtime protocol v1 and reports its engine as `V8 <version>`.

      {:ok, {executable, args}} = Pea.Codemode.V8.command([])
      # executable: ".../priv/codemode-host"
      # args:       []

  ## Sandbox

  The host removes globals such as `console` and `WebAssembly` before the
  Pea prelude runs. The prelude provides `console.log` and access to the
  tools exposed by `Pea.Tool.Codemode`. Tool calls run in the Pea environment.

  ## Limits

  A request past `timeout_ms` is a `"timeout"` trap.
  A heap past `memory_mb` is an `"out of memory"` trap.
  The heap limit applies to the isolate. Total process memory can be higher.
  Deep recursion throws a catchable `RangeError`.
  Closing stdin stops a running request, and the host exits with status 0.
  """

  @behaviour Pea.Codemode.Runtime

  @doc "Returns the path to the built V8 host and its empty argument list."
  @impl true
  @spec command(keyword()) :: {:ok, {Path.t(), [String.t()]}} | {:error, String.t()}
  def command(_opts) do
    host = Application.app_dir(:pea_codemode_v8, "priv/codemode-host")

    if File.exists?(host) do
      {:ok, {host, []}}
    else
      {:error, "codemode-host not found at #{host}. Run mix compile."}
    end
  end
end
