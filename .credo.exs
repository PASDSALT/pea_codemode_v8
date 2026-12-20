%{
  configs: [
    %{
      name: "default",
      files: %{included: ["lib/", "test/"], excluded: []},
      strict: true,
      checks: %{
        enabled: [
          # This is a typed library: every public function gets a @spec. Credo
          # only checks that one is *present* — whether it's correct is Dialyzer's
          # job. Note this check ships disabled by default and undocumented as
          # such, so enabling it explicitly is required.
          {Credo.Check.Readability.Specs, []},
          # Valuable given how much of this codebase is fallible pipelines: it
          # pushes toward clean `with` chains instead of tagged-tuple smuggling.
          {Credo.Check.Readability.WithCustomTaggedTuple, []},
          # The threshold counts dotted parts, so 2 exempts `Pea.Config.region()`
          # while still flagging `Pea.Bedrock.ConverseStream.Translator`. Aliasing
          # a sibling inside our own top-level namespace buys nothing; aliasing a
          # deeply nested module does.
          {Credo.Check.Design.AliasUsage, priority: :low, if_nested_deeper_than: 2},
          # These two will bite Core.step/2 and the gen_statem's handle_event/4.
          # Conform rather than disable: splitting per-input and per-{state,event}
          # clauses into named private handlers genuinely reads better.
          {Credo.Check.Refactor.Nesting, max_nesting: 2},
          {Credo.Check.Refactor.CyclomaticComplexity, max_complexity: 9}
        ],
        disabled: [
          # High friction, pure style, no bugs prevented. Off by choice.
          {Credo.Check.Readability.AliasOrder, []},
          {Credo.Check.Readability.StrictModuleLayout, []}
        ]
      }
    }
  ]
}
