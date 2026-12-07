**`flowproof mcp install --claude-desktop` reaches the Microsoft Store build of Claude on Windows.** It always wrote
`%APPDATA%\Claude\claude_desktop_config.json`, but Claude installed from the
Store reads its settings from `%LOCALAPPDATA%\Claude-Data\claude_<id>` (older
Store builds: `%LOCALAPPDATA%\Packages\Claude_<id>\LocalCache\Roaming\Claude`)
and leaves `%APPDATA%\Claude` with only leftovers. The entry was written and
reported as written, yet Claude never loaded the server, so Flowproof
Desktop's Connect could not take effect. On Windows the engine now writes to
the first of those folders that already has Claude's settings file, else the
first that exists, else `%APPDATA%\Claude` as before; `--remove` uses the
same file. macOS and Linux are unchanged.
