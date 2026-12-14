**`flowproof_run` returns a suite's report when a flow in it could not run.**
A suite in which one flow errors, for example on a variable that is not set,
exits 2, and the MCP server treated every exit 2 as the engine breaking. The
call came back marked as an error whose text was the last line of progress
output, with the suite's summary tucked under `result`, so an agent was told
the run broke and not why, although the summary named each flow and its
reason. The summary now comes back as an ordinary result: `passed: false`,
the flows under `report`, and `exit_code: 2` to tell it from a suite whose
flows all ran. A run that prints no suite summary is still an error (#945).
