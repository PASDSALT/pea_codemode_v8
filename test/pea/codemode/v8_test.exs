defmodule Pea.Codemode.V8Test do
  # What V8 does where the protocol lets a codemode runtime choose.
  # Pea.Codemode.V8.ConformanceTest covers the protocol.
  use ExUnit.Case, async: true

  alias Pea.Codemode.ConformanceTest
  alias Pea.Codemode.V8

  describe "command/1" do
    test "returns the host in priv" do
      assert {:ok, {host, []}} = V8.command([])
      assert File.exists?(host)
    end
  end

  describe "the codemode runtime" do
    setup do
      port = ConformanceTest.open(V8)
      %{port: port, init: ConformanceTest.send_init(port, memory_mb: 32)}
    end

    test "reports V8 as its engine", %{init: init} do
      assert %{"ok" => %{"protocol" => 1, "engine" => "V8 " <> _version}} = init
    end

    test "throws a catchable RangeError on deep recursion", %{port: port} do
      assert ConformanceTest.send_call(port, "recurse", nil) == %{"ok" => ["RangeError"]}
    end

    test "traps out of memory", %{port: port} do
      assert ConformanceTest.send_call(port, "hog", nil) == %{"trap" => "out of memory"}
      assert_receive {^port, {:exit_status, 1}}, 5_000
    end

    test "names the request it can't take", %{port: port} do
      assert ConformanceTest.send_init(port) == %{"error" => "init was already sent"}
    end

    test "names the method that doesn't exist", %{port: port} do
      assert ConformanceTest.send_call(port, "missing", nil) ==
               %{"error" => "TypeError: prelude.missing is not a function"}
    end

    test "exits when stdin closes mid-request", %{port: port} do
      Port.command(port, [JSON.encode!(%{"call" => %{"method" => "spin"}}), ?\n])
      {:os_pid, pid} = Port.info(port, :os_pid)
      Port.close(port)

      assert wait_for_exit(pid, 2_000) == :exited
    end
  end

  describe "requests out of order" do
    test "a call before init is an error naming init" do
      port = ConformanceTest.open(V8)
      assert ConformanceTest.send_call(port, "echo", 1) == %{"error" => "send init first"}
    end

    test "a prelude that fails to load names the SyntaxError" do
      port = ConformanceTest.open(V8)

      assert %{"trap" => "prelude failed: SyntaxError" <> _} =
               ConformanceTest.send_init(port, prelude: "(")
    end

    test "a prelude that isn't an object is a trap" do
      port = ConformanceTest.open(V8)

      assert ConformanceTest.send_init(port, prelude: "1") ==
               %{"trap" => "prelude failed: TypeError: the prelude must evaluate to an object"}
    end
  end

  # Polls until the OS process is gone. The port is closed, so no exit_status arrives.
  defp wait_for_exit(pid, ms_left) when ms_left <= 0, do: {:running, pid}

  defp wait_for_exit(pid, ms_left) do
    case System.cmd("kill", ["-0", to_string(pid)], stderr_to_stdout: true) do
      {_, 0} ->
        Process.sleep(50)
        wait_for_exit(pid, ms_left - 50)

      _ ->
        :exited
    end
  end
end
