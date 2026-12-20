defmodule Pea.Codemode.V8.ConformanceTest do
  use ExUnit.Case, async: true

  use Pea.Codemode.ConformanceTest, runtime: Pea.Codemode.V8
end
