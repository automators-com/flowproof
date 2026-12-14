**The flows skill now says how to write a flow that enters data.** The
`flowproof-flows` skill told a coding agent which tool to call but not how to
give a flow its data. An agent that had fetched test data from another tool
could write a step such as "Fill in the form with the customer's details",
and with an authoring model configured the recording filled the form with
values the model made up, then failed on the assertions that expected the
real ones (#943). The skill, the server's instructions and the
`flowproof_record` description now say to name data as `${VAR}`, put the
values in a file and pass it as `vars`. A project that already has the skill
keeps its old copy until `flowproof mcp install --force` is run there.
