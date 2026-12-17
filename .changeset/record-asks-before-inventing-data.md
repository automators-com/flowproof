**A recording uses the data you supplied, and asks before making any up.**
With an authoring model configured, a step that did not name its data, such
as "Fill in the registration form", was filled with values the model made up,
even when a values file held the real ones. The recording typed them as
literals, the checks that expected the supplied values failed, and nothing
said which values were whose (#943, #947).

The model is now told which values `--vars` and `--var` supply, by name and
never by value, and types a reference to one where it fits, so the trace
keeps `${NAME}` and replays with other rows. A step that needs data nothing
supplies stops the recording instead: the result names the missing fields,
and the repair loop leaves that step alone rather than write values of its
own into the flow. `flowproof record --invent-data` (`invent_data` on the
`flowproof_record` tool) lets the model make that data up, and the result
then lists what it made up as a warning on the step. The MCP server and the
`flowproof-flows` skill tell an agent to ask you before passing it, and to
stop and ask when a tool that should have supplied the data failed.

**This changes the default.** A flow that relied on made-up data now stops at
that step on its next `record` until you supply the data or pass
`--invent-data`. Replaying an existing trace is not affected. A project that
already has the skill keeps its old copy until `flowproof mcp install --force`
is run there.
