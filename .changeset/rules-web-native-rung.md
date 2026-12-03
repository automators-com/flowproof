- **Web steps recorded with `--author rules` now export to Tosca.** A target
  the rules found by its label was recorded only by that label and its
  accessible name, so the Tosca exporters refused the step for having no DOM
  id, while the same step recorded through a model exported fine. The recorder
  now also stores the element's own id as the last rung of the step's
  selectors, or its `name` when the id looks generated (UI5's `__xmlview0--…`,
  SAP WebGUI's `M0:46:::…`) or is not unique on the page; a `name` selector
  exports where CSS selectors are accepted, not as an html id. Replay tries it only
  after every other rung misses, so existing flows replay as before. (#907)
