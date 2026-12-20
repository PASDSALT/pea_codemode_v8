opts = [runtime: Pea.Codemode.V8, exclusive: [Pea.Tool.Read]]
context = Pea.Tool.Context.new(root: __DIR__, tool_call_id: "demo", opts: opts)

code = ~S"""
const {content} = await tools.read({path: "offline.exs"})
const lines = content.trim().split("\n")
console.log("Read", lines.length, "lines")
return lines[0].startsWith("opts =")
"""

{:ok, "Script completed\nRead " <> result} = Pea.Tool.Codemode.execute(%{"code" => code}, context)
true = String.ends_with?(result, " lines\ntrue")
IO.puts("Read " <> result)
