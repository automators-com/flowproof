# Changelog

All notable changes to flowproof are recorded here. Versions follow the
workspace version (Rust crates, the Python wheel, and the npm package move
together).

## 0.33.0

- **An SAP GUI step that names its control by text now also records the control's scripting id.** `Click the "Sales" tab` used to record only the text it was given. A tool that finds SAP controls by id, such as Tosca, then had nothing to find the control by, and a tab can only be opened through the tab strip its id names. The recorder now adds the id the control had when the step ran as a second `sap-com` `native_id` rung, after the text, the way a web step found by its label gets its element's id (#907). Replay still tries the text first. The id is read straight after the step's fingerprint and reuses that screen walk, so recording is no slower. ([flowproof-desktop#579](https://github.com/automators-com/flowproof-desktop/issues/579))

## 0.32.0

- **A recording uses the data you supplied, and asks before making any up.**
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
- **An SAP GUI recording says whether a field is shown as a link.** Tosca
  finds an SAP field that is both a hotspot (SAP shows it as a link) and an
  output field (it shows text and takes no input) as a `Link`, and any other
  as a `TextBox`. The recording did not say which a field was, so the
  desktop app's Tosca export typed every field as a `TextBox`, and a check
  on a field such as a sales order's sold-to name could not be found. An SAP
  GUI step's `observed.fingerprint` now carries `hotspot: true` and
  `output_field: true` when they hold (flowproof-desktop#578). A page check (`page shows X`)
  whose text one control held now also carries that control's fingerprint:
  its type, name, label, screen and these two, so an exporter can check it
  on its screen. Both are read for that one control only, so recording a
  page check is no slower. Replay is unchanged; record a flow again to get
  them.

## 0.31.0

- **An SAP GUI recording says which screen each control is on.** A recorded
  web step has carried `observed.fingerprint` since 0.23.20: what kind of
  control the step acted on, its name and label, and the title of its page.
  An SAP GUI step carried none, so an exporter could not tell which controls
  share a screen, and the desktop app's Tosca export gave every SAP step a
  module of its own. An SAP GUI step now records the control's type
  (`GuiCTextField`), its technical name (`VBAK-AUART`), its tooltip as the
  label, the caption of the window it is in (a popup's own caption for a
  control on a popup) and the transaction code. As on the web these are
  labels, never values: a field's text is not recorded, and only a control
  whose text is its caption (a button, a tab, a checkbox) gives it as a
  label. Replay is unchanged, since a fingerprint is never a locator; record
  a flow again to get them.

## 0.30.0

- **A repair report no longer outlives the recording it is about.**
  `<flow>.repair.json` was written whenever repair ran and never removed, so
  a flow that later recorded cleanly kept an old report beside it. A report
  can quote what the application's screen showed when a check failed. Every
  recording now starts by removing the last one's report, and writes a new
  one only if repair runs.
- **`record --resume` remembers the step a recording stopped at, and takes a
  note about it.** A resumed recording replayed the steps that had passed and
  then worked on the stuck step as if nobody had seen it before, so the model
  often repeated the attempt that had just failed. The checkpoint now keeps
  how the recording stopped at that step and what repair tried, and the model
  is given it when the step is authored again. `--note "<text>"` adds what you
  saw, in your own words, for example "the success message is the green
  banner at the top". It steers how the step is found or checked and never
  changes what a check expects. If the recording stops at the same step
  again, the note is kept with the rest. The note is sent to your model
  backend and written to `<flow>.checkpoint.json`, so leave out secrets.
  `flowproof_record` takes it as `note`.
- **`flowproof_run` returns a suite's report when a flow in it could not run.**
  A suite in which one flow errors, for example on a variable that is not set,
  exits 2, and the MCP server treated every exit 2 as the engine breaking. The
  call came back marked as an error whose text was the last line of progress
  output, with the suite's summary tucked under `result`, so an agent was told
  the run broke and not why, although the summary named each flow and its
  reason. The summary now comes back as an ordinary result: `passed: false`,
  the flows under `report`, and `exit_code: 2` to tell it from a suite whose
  flows all ran. A run that prints no suite summary is still an error (#945).
- **The flows skill now says how to write a flow that enters data.** The
  `flowproof-flows` skill told a coding agent which tool to call but not how to
  give a flow its data. An agent that had fetched test data from another tool
  could write a step such as "Fill in the form with the customer's details",
  and with an authoring model configured the recording filled the form with
  values the model made up, then failed on the assertions that expected the
  real ones (#943). The skill, the server's instructions and the
  `flowproof_record` description now say to name data as `${VAR}`, put the
  values in a file and pass it as `vars`. A project that already has the skill
  keeps its old copy until `flowproof mcp install --force` is run there.
- **A kept browser can now be headless.** `run --leave-open` and `run --attach`
  refused `--headless`, and a run with either always showed the browser, so
  keeping a browser between runs and showing it were one choice. A caller that
  wanted to run part of a web flow from a later step with nothing on screen
  could not: the desktop app, with its browser turned off, still opened a
  window on every replay. `run --headless --leave-open <file>` now starts the
  kept browser with no window, and `--attach` carries on in it. With no flag a
  kept browser is shown, as before. It stays shown or hidden for as long as it
  is open, so `--headed` and `--headless` change nothing on an `--attach` run;
  the session file records which it is. `--keep-open`, which waits for you to
  close the window, still needs one and still refuses `--headless`.

## 0.29.0

- **A repair while recording no longer rewrites the whole flow file.** A
  repaired step was written back from parsed YAML, which deleted every
  comment in the file, re-indented every step and dropped quotes. A repair
  now replaces the step's own lines and leaves every other line as written,
  for a rewritten step and for a widened `within Ns` wait. A flow-style step
  list (`steps: [a, b]`) can't be edited in place and is still written whole.
- **A recording now keeps the visible text of the option a dropdown step
  picked.** A step such as `Select 3000000 from the "id:insurancesum" field`
  can name an option by its `value` attribute or by the start of its text,
  and Flowproof matches either. The trace kept only what the step wrote, so
  an exporter for a tool that matches an option's visible text, such as
  Tosca's ComboBox, wrote a value the tool rejected ("'3000000' is not a
  valid option"). A step that picks from a `<select>` on the web now carries
  `observed.selected_options` with the text of each selected option, for
  example `["3.000.000,00"]`. Replay does not read it, so existing traces
  replay as before; record a flow again to add it. It is left out when the
  step names its option through a `${...}` reference, so a value from a
  variable is still never written to a trace.

## 0.28.0

- **Repair while recording now uses every attempt `--repair-attempts` allows.**
  Repair stopped as soon as the model said a failure couldn't be fixed in the
  flow, or when the same step failed the same way after a change, then gave the
  flow one extra run from the start. So with `--repair-attempts 5` a recording
  often ran only twice more, and the model's verdict, a judgment from one look
  at the app, decided when testing stopped. Now every attempt is one run, until
  a run passes or the attempts are spent. When the model's answer changes
  nothing (it calls the failure unfixable, repeats a change, or proposes one
  Flowproof refuses), the flow runs again unchanged from the start in a fresh
  session, and the model is asked again on the next attempt. Only a problem no
  run can change stops repair sooner. With `FLOWPROOF_PROGRESS=1`, every line of
  an attempt starts `[RETRY] N of M`: one when it asks the model, and one with
  the model's answer and the run that follows, ending "Running the flow again
  from the start; it may fail the same way" when the answer changes nothing.
  These replace the `[PROGRESS]` lines repair used to print. The repair report
  no longer has a `fresh_retry` section.
- **Repair while recording now fixes steps inside `when:`, `repeat:` and `in:`
  blocks.** When a recording failed on one of those steps, the repair loop
  looked for it only among the flow's top-level steps. It didn't find it, so it
  gave up without retrying and without the fresh retry, even though the model
  had already been asked for a fix. In a multi-app flow every step is inside an
  `in:` block, so repair never worked there at all. Repair now finds the failing
  step at any depth and patches it where it is written. The search now reads the
  flow file rather than the loaded flow, so a step after a top-level `foreach:`
  is patched in the right place too. The search used to count the expanded
  `foreach:` entries, which the file doesn't have.
- **Repair while recording now retries a failing check instead of stopping.**
  When an `assert:` failed, the model was told only in general terms not to
  weaken assertions, so it often rewrote what the check expects. The engine
  refused that edit, and the refusal ended repair: no retry and no fresh retry,
  so whether a failing check got retried came down to how the model happened to
  answer. The model is now told up front that a check's expectation is fixed and
  that it can let the check wait longer. A check without a `within Ns` can now
  be given one, where before that answer couldn't be applied either. An edit the
  engine refuses no longer ends repair: the model hears why and tries again
  within the same `--repair-attempts` limit.

## 0.27.1

- **`flowproof mcp install --claude-desktop` reaches the Microsoft Store build of Claude on Windows.** It always wrote
  `%APPDATA%\Claude\claude_desktop_config.json`, but Claude installed from the
  Store reads its settings from `%LOCALAPPDATA%\Claude-Data\claude_<id>` (older
  Store builds: `%LOCALAPPDATA%\Packages\Claude_<id>\LocalCache\Roaming\Claude`)
  and leaves `%APPDATA%\Claude` with only leftovers. The entry was written and
  reported as written, yet Claude never loaded the server, so Flowproof
  Desktop's Connect could not take effect. On Windows the engine now writes to
  the first of those folders that already has Claude's settings file, else the
  first that exists, else `%APPDATA%\Claude` as before; `--remove` uses the
  same file. macOS and Linux are unchanged.

## 0.27.0

- **Vision mode reads text correctly again on a fresh machine.** Since
  0.23.33 the OCR models were downloaded from the ocrs author's Hugging Face
  repository, which holds the original January 2024 models. This ocrs misreads
  with them, so on macOS and Linux every machine without an older cached copy
  got wrong OCR, and CI's vision tests failed from the day its cache expired.
  The engine now downloads the current models (published 2026-09-13) from a
  release of this repository, checks each against its pinned SHA-256 before
  installing or using it, and installs through a temp file of its own, so two
  installs at once no longer fail with "No such file or directory" or leave a
  half-written model. Models are cached as `.onnx`; an older `.rten` cache is
  no longer used and the models are downloaded once more.

- **The trace schema accepts steps without selectors.** It required every
  step to have at least one, while page checks, key presses, launches,
  downloads and typing into the focused element are recorded with none, as the
  trace format documents. All 11 committed example traces failed
  validation on those steps alone. Traces are unchanged; tools that validate
  them against `trace-v1.schema.json` now accept what the engine writes.
- **A SAP page check records where it found its text.** `page shows X` on SAP
  GUI passes when X is anywhere on the screen, and the trace kept no record of
  where: the window title, the status bar or a field. Exporters that verify one
  control at a time, such as Tosca, could not map these checks. When exactly
  one control held X, the step now carries `observed.found_in` with that
  control's scripting id and type (`wnd[0]/sbar`, `GuiStatusbar`). It names a
  place, never what it showed, and replay still checks the whole screen
  (#906).

- **A click that leaves the page still records what it clicked.** The
  recorder notes each target's kind (`button`, `input[text]`, …) under
  `observed.fingerprint`, but it read the target after the action had run. A
  click that submits a form or navigates, such as Fiori's "Log On", had taken
  its own target off the page by then and recorded nothing, so exporters that
  type controls by kind could not export the step. The fingerprint is now read
  before the action, and afterwards only when the target appeared while the
  action waited for it (#910). Replay is unchanged: the fingerprint is never a
  locator.
- **`Click "X"` clicks X when X is on the screen.** Recording the Fiori
  launchpad's `Click "Procurement Overview"`, the model first clicked the
  shell's "Home - Show All My Apps" button, which opened a menu, then pressed
  Escape and clicked the tile. All three were kept, so replay opened and closed
  a menu before every real click. When a step is a click on one quoted label,
  the label is on the screen, and the model's first click goes to something
  else, it is now asked once to click the named element directly. A model
  that stands by its pick is believed, and a menu that has to be opened first
  is untouched, because then the label is not on the screen yet (#913).
- **Fields inside a frame, table cells and scoped targets note what they
  are.** The recorder notes each target's kind (`input[text]`, `button`, …)
  under `observed.fingerprint`, but skipped targets inside a same-origin
  iframe, table cells and targets scoped to a container. That covers every SAP
  WebGUI field inside the Fiori launchpad, so exporters that type controls by
  kind could not export those steps. A framed target is now described through
  the frame's own resolver, the same one its actions use, and a cell or scoped
  target through the element it resolves to (#910). As before, labels are
  read, never values, and replay is unchanged.
- **A Fiori control's step names its UI5 class.** On a SAPUI5 page, a
  control's root element is typed by the control, not by its tag: a launchpad
  tile renders as `<a role="link">`, yet Tosca drives it as the tile's Button
  and finds no Link there. When a step's target is a UI5 control's root
  element, `observed.fingerprint` now carries `ui5_type` (for example
  `sap.m.GenericTile`), so exporters can type it the way those tools do
  (#912). It is a class name, never a value, and absent everywhere else.
- **Web steps recorded with `--author rules` now export to Tosca.** A target
  the rules found by its label was recorded only by that label and its
  accessible name, so the Tosca exporters refused the step for having no DOM
  id, while the same step recorded through a model exported fine. The recorder
  now also stores the element's own id as the last rung of the step's
  selectors, or its `name` when the id looks generated (UI5's `__xmlview0--…`,
  SAP WebGUI's `M0:46:::…`) or is not unique on the page; a `name` selector
  exports where CSS selectors are accepted, not as an html id. Replay tries it only
  after every other rung misses, so existing flows replay as before. (#907)
- **A click that navigates or submits still records what it clicked.** The
  fingerprint read was already moved to before the action (#914, #910), but
  the a11y hint and the native id were still read only after — both failed
  for the exact clicks that most need a type to export, and
  `<button>Login</button>` on the-internet.herokuapp.com was carrying no
  a11y, no native id and no fingerprint on the one navigating step. The
  reads move to before the action too, with the post-action read kept as a
  fallback for the case the target only appeared while the action waited
  for it. Exporters that key off the recorded element kind (role=button /
  fingerprint.kind=button → Tosca's Button scope) now work automatically
  for a form-submit login click. (#910)

## 0.26.0

- **`flowproof mcp install --codex` registers the server with Codex.** Codex
  takes its servers as TOML in `~/.codex/config.toml`, so `mcp install` only
  printed an entry to paste. `--codex` now writes the `[mcp_servers.flowproof]`
  table there itself, or in `$CODEX_HOME`. The edit keeps your comments, your
  other servers and settings, and any keys you added to the table. It takes the
  same `--command`, `--force` and `--remove` as `--claude-desktop`, so Flowproof
  Desktop can connect Codex to the engine it bundles.

## 0.25.0

- **`flowproof mcp install --claude-desktop` registers the server with the
  Claude desktop app.** The app reads one `claude_desktop_config.json` per user,
  not a project file, so `flowproof mcp install` could not set it up. The new
  flag adds the `flowproof` entry there and keeps the app's other settings. The
  app starts local servers in `/`, with no project, so a call with a relative
  path and no `cwd` now comes back with a hint to pass the project's folder, and
  a leading `~` in `cwd` or a flow's path now means the home folder: in a real
  chat the agent's first call passed `cwd: "~/…"` and failed.
- **`flowproof mcp install --command <path>` and `--remove`.** `--command`
  writes the given engine path into the client's config in place of
  `flowproof`, for an engine that is not on PATH, such as the one Flowproof
  Desktop bundles. `--remove` takes the `flowproof` entry out again, keeping
  every other server and setting, and leaves an entry it did not write alone
  unless you pass `--force`.
- **The MCP server's "pass `cwd`" hint now works on Windows.** A client that
  starts `flowproof mcp` in a filesystem root, with no project, gets a hint to
  pass the project's folder as `cwd` when a call fails. The check only knew the
  Unix root `/`, so a server started in `C:\` never gave the hint. The hint now
  names the folder the server is running in.

## 0.24.0

- **A coding agent can record, replay and repair your flows itself, with
  `flowproof mcp`.** The only way for Claude Code, Codex CLI, Cursor or VS Code to
  drive flowproof was the Python `flowproof-mcp` server, behind a pip extra that
  most installs never had. `flowproof mcp` is a stdio MCP server in the binary you
  already have, with five tools:

  - `flowproof_record` performs a flow against the live app and writes its trace,
    headless unless asked. A step it cannot author comes back as
    `needs_clarification` (what was ambiguous and what the screen offered) as an
    ordinary result, so the agent can reword the step and record again.
  - `flowproof_run` replays a flow, or every flow in a folder, with no model
    calls. A failing flow is a result to read, with its steps at `report.steps`,
    not an error.
  - `flowproof_heal` writes a repair proposal beside the trace. It overwrites the
    trace only when the call passes `reviewed: true`, which the agent sends after
    you have reviewed the proposal and said to apply it.
  - `flowproof_doctor` checks whether an authoring model is configured or SAP GUI
    can be reached, and `flowproof_audit` returns a suite's control coverage.

  A flow whose files would run a command (suite hooks, a spec's `agent.command`,
  a Windows launch command) is refused, with the command and its file named,
  unless the call passes `allow_exec: true`. A `FLOWPROOF_ALLOW_EXEC` the client
  inherited does not count. Each call can name the folder it runs in, a client
  that asks gets the engine's progress lines, and cancelling a call stops the
  engine and everything it started, such as its browser.

  `flowproof mcp install` registers the server in `.mcp.json` (Claude Code,
  GitHub Copilot), and in `.cursor/mcp.json` or `.gemini/settings.json` when the
  project has those folders. When the project installs flowproof itself, the
  entry runs `npx --no flowproof mcp`. It also writes a `flowproof-flows` skill
  that tells the agent when to use each tool and when to ask you first. In Claude
  Code, `/plugin install flowproof --marketplace automators-com/flowproof` sets up
  the server and skills for every project instead. See `docs/mcp-server.md`.

  The Python `flowproof-mcp` still works, unchanged, but is archived as
  `_archived_mcp_server.py`. If you use it, say so before it is removed.

- **Your Claude or ChatGPT subscription can drive authoring instead of an API key (experimental).**
  Recording, repair, heal, and drafting from a video, a document or a codebase
  all needed an Anthropic or OpenAI API key, so someone who already pays for
  Claude or ChatGPT had to set up and pay for API access as well.
  `flowproof config ai --provider claude-code` (or `codex`) now uses your own
  Claude Code or Codex, through its ACP adapter and under the login it already
  has, as the model. flowproof never touches that login: the agent runs in an
  empty folder, sees none of flowproof's secrets or API keys, and is refused
  any tool, file or terminal it asks for. `flowproof doctor --ai` shows whether
  it is installed and signed in. Replay is unchanged and still calls no model.

- **A trace recorded on your Claude or ChatGPT subscription says so.** The
  trace header's `agent.backend` knew only `anthropic` and `openai-compatible`,
  so a recording made through `claude-code` or `codex` was labelled
  `openai-compatible`, an API it never called. It is now `claude-code` or
  `codex`, and the schema and `docs/trace-format.md` list both. An older
  engine cannot read such a header; replay never uses it.

- **`author-from-video --frames-out <dir>` shows what the model would see.**
  When a video draft missed a step there was no way to tell whether the model
  misread a frame or never got one. `--frames-out` chooses the frames a draft
  would be made from and writes them as JPEGs beside a `manifest.json` with each
  frame's time, the part of the screen kept after trimming, and how many changed
  moments the 60-frame budget dropped. No model is called and no draft is
  written. It is also how the new video-to-flow evals read frame selection.

- **`author-from-video --frames-dir <dir>` drafts from frames chosen earlier.**
  Drafting the same recording twice meant decoding it twice, and a change to
  frame selection between the two runs made them incomparable. `--frames-dir`
  takes the folder `--frames-out` wrote and drafts from exactly those frames,
  with no ffmpeg involved. The video-to-flow evals use it to score prompt and
  model changes against committed frames.

- **`author-from-video --help` no longer says `--check` reports how many frames would be sent.**
  `--check` only probes the video for its length and picture size; frames are
  chosen when drafting. The help text now says so, matching the authoring docs.

- **A `${VAR}` that resolves to blank no longer makes a check pass on any page.**
  The grammar refuses blank expected text, but a reference got past it, and a
  value that arrived empty at run time (`--var ORDER_ID=`, an `env_from` or
  DataMaker line with nothing after the `=`, a blank values-file entry) left
  `page shows ${ORDER_ID}` checking for blank text, which every page contains.
  A data source that returned nothing turned the check into a silent pass.
  Positive `shows`, count, `url contains` and `title contains` checks now fail
  on record and replay, naming the variable. A `when:` or `repeat: until:`
  condition fails the same way in either polarity, rather than taking or
  skipping its branch without reading the app.

- **An API check's `body_contains` or `header_contains` no longer passes on a blank `${VAR}`.**
  A value that arrived empty left the check looking for blank text, which
  every response contains, so only the status could fail the step: a 200 with
  the wrong body passed. Recording and replay now fail the check, naming the
  variable, as they already do for a blank `shows` or `url contains`.

- **A `when:` or `repeat: until:` whose `${VAR}` is unset at replay now stops the run by name.**
  Every other step fails closed on an unset variable, but a condition read the
  failed check as "does not hold". A flow recorded where the variable was set
  and replayed where it was not (CI, another machine, another environment)
  skipped the `when:` block with its checks unrun and passed, and a `repeat:`
  ran every pass against the app before reporting that its condition never
  held. Replay now names the missing variable before reading the condition.

- **A `when:` or `repeat: until:` condition now reads `${VAR}` while recording.**
  Recording compared the condition's raw text against the app, so
  `when: page shows ${ORDER_ID}` looked for the literal `${ORDER_ID}` and never
  held: the block was never recorded, and every replay passed without running
  the checks inside it. A `repeat:` whose `until:` named a variable ran to its
  bound. Replay already resolved the reference, so record and replay read the
  same condition differently. Recording now resolves it for the comparison, the
  trace keeps the reference, and an unset variable fails the recording by name.

- **A captured value is no longer read for `${VAR}` references.** A value a
  flow remembered from the app under test (`Remember … as`, an `assert_api`
  `expect.capture`, or a downloaded file's name) was put into a step and the
  result was then scanned for `${VAR}`. A page or API that returned
  `${SOME_SECRET}` had that environment variable's value, secrets included,
  typed into the app or sent in a later `assert_api` request, and captured
  text that legitimately held `${…}`, such as `report-${date}.xlsx`, failed as
  an unset secret. Typed text, `assert_api` requests, spreadsheet paths,
  `exports:` and a surface's launch command now fill in captures and `${VAR}`
  in one pass, on record and replay, so a captured value is used as written.
  An agent block refuses a captured value holding a `${VAR}` reference rather
  than passing it on.

- **A secret in a flow's address no longer shows up in a navigation error.**
  When a web flow's `url:` or a `Go to` step held a `${VAR}`, such as
  `https://${API_USER}:${API_TOKEN}@host/` or `?token=${TOKEN}`, and the host
  couldn't be reached, the `navigating to …` error quoted the resolved
  address, secret included, on stdout, in result.json and junit.xml, and in
  the record repair loop. Record and replay now write each such value back as
  its `${NAME}`, on the first launch and on a mid-flow `Go to`, and so does a
  multi-surface flow when it launches a surface.

- **A suite hook that prints no longer breaks `--json`.** `before_each` and
  `after_each` wrote to the same stdout as `flowproof run --json`'s report, so a
  single `echo` in a hook put text in front of the JSON. The desktop app,
  `flowproof mcp` and CI scripts then could not parse the run's result, and a run
  that passed could be reported as an error. Hook output now goes to stderr,
  where it is still shown, and stdout carries only the report.

## 0.23.35

- **Drafting from a screen recording no longer needs a browser.**
  `author-from-video` read a recording by playing it in Chrome or Edge, so it
  read only what that browser could play: a Chromium build without proprietary
  codecs could not open an H.264 `.mp4` at all (#838), OBS `.mkv` and `.avi`
  files were hit and miss, and the error advised re-exporting as H.264 even when
  the file already was. It also tied a recording of SAP GUI or a desktop app to
  a browser it had nothing to do with. Recordings are now read by a decode-only
  ffmpeg that ships with flowproof: H.264, VP8/VP9, AV1 and ProRes in `.mp4`,
  `.mov`, `.webm`, `.mkv` or `.avi`, decoded in one pass instead of one seek and
  screenshot per sample. HEVC (H.265) is left out of that build on purpose and
  says to export as H.264; `--check` now fails on a file it can describe but not
  decode. `FLOWPROOF_FFMPEG` points at another ffmpeg.

- **`author-from-video` refuses a video that shows no app being used.**
  Driving footage, a film, a recorded talk or an empty screen used to come back
  as a "draft" whose only step was the model's note that no app was visible.
  It now fails with `the video shows no app being used: <what it shows>` and
  writes no file. A reply with no action at all, only flagged or out-of-scope
  lines, is refused the same way (as "no steps were read").

- **Typing into a terminal's fields over pixels lands in the field, and a value
  that never arrived fails the step.** A host terminal draws a field as a plain
  fill on the line under its label, with no border. Vision looked for a bordered
  box beside the label, so it typed beside the label onto protected text, where
  the terminal drops keystrokes. The trace also recorded the field as
  `right_of`, so replay went to the same wrong place. Such a field is now found
  as a fill, below its label as well as beside it, and entered at its first
  character rather than its middle: a click mid-field put the cursor halfway in,
  and the rest of the value spilled into the next field. The recording says
  `below`, so replay types where recording did. A click on such a label is
  likewise a click into its field: the field has no text of its own, so the
  model clicked the label, and the cursor sat on protected text. The model could
  also type a value one key at a time, and no single key press is checked
  because it may be a hotkey that shows nothing. Eight digits typed onto a label
  then vanished, and the recording passed with the field empty. On vision, a run
  of key presses is now typed as text, and like any typed value it must appear
  on screen or the step fails (#846).

- **A terminal's status line no longer stops a vision recording as the previous
  step's failure.** A host screen can show a standing message for as long as its
  input is incomplete, such as `1/01 :Eingabe unvollständig`. The authoring
  model reported that line as a problem the previous step had left behind.
  Recording stopped at the next step, with advice to add a wait that could never
  help. On vision, a "previous step left a problem" report is now only believed
  when the screen bears it out. It is refused when the quoted words were already
  showing before the previous step ran, when the screen does not show them at
  all, or on a flow's first step, where nothing has run yet. The comparison
  tolerates how OCR misreads a terminal font: dropped umlauts, `0`/`O`, `1`/`l`
  and spacing. A refused report does not use up the retry the step may need, and
  the model is told up front that standing messages are not failures. Reports of
  text the previous step did bring still stop the recording. Their hint no
  longer calls them a loading race: it says the screen still shows a problem and
  to check that step first (#846).

- **A trace's recording-bundle path now resolves the same on every OS.** A trace
  header's `recording.dir` is `/`-delimited by contract, which the format now
  says, and `heal` reads it one `/`-separated segment at a time, joined with the
  host's separator, instead of handing the raw string to `Path::join`. A trace
  recorded on Windows finds its filmstrip on macOS or Linux, and the reverse,
  without depending on how each OS parses the string. A `dir` that leaves the
  trace directory still resolves to no frames.

## 0.23.34

- **Draft a flow from a screen recording.** `flowproof author-from-video`
  (experimental) turns one recording into one draft `.flow.yaml`, the way
  `author-from-doc` does for a test-case PDF. The video is decoded in the Chrome
  or Edge web flows already use, so nothing new is installed; the frames where
  the screen changed (up to 60) go to the configured model in one call, which
  writes the user's actions in order. The draft never asserts, since a recording
  shows what happened rather than what should, and anything the frames cannot
  explain is flagged for `record` to resolve. `--check` reads the video without
  a model call; `--json` reports the draft's steps in the same shape as
  `author-from-doc`.

- **Web flows reject cookie-consent dialogs by themselves.** Almost every public
  site shows one, and a flow had to carry its own step for it, which was wrong
  more often than not: the dialog loads after the page, appears again on another
  domain mid-flow, and is missing from recordings and test cases made by someone
  who had already consented. A web flow now presses a known consent manager's
  own "reject all" control whenever its dialog appears, on any page and domain,
  and never accepts. consentmanager.net (including its shadow-DOM dialog),
  OneTrust and Cookiebot are supported, each checked against a live site; any
  other dialog is left alone and blocks the flow with the error naming it, as
  before. `browser: consent: keep` turns it off for a flow that tests the
  dialog. The trace records which, so traces recorded before this replay exactly
  as they did. The repair loop no longer writes steps that accept cookies, and
  reports a blocking consent dialog instead.

- **A late cookie-consent dialog no longer undoes a step.** On Stadtwerke
  Flensburg the consent dialog appeared a second after replay's first click, and
  rejecting it closed the "Produkte" menu that click had just opened, so the
  next step failed as obscured. Before a step acts on a page whose consent
  manager is loaded but has not decided yet, it now waits until the dialog has
  appeared and been rejected. A page without a known consent manager never
  waits, and no page waits once it is 8 seconds old.

- **A typed value is picked from its field's suggestion list.** An address field
  that only accepts a value chosen from its autocomplete list (a postcode, a
  street) was typed into and never picked: the list stayed open over the next
  button, whose click was refused as occluded, and the fields that depend on the
  pick stayed disabled. When recording, after typing, a suggestion list that
  belongs to the field and offers exactly the typed text once is clicked, and
  that click is written into the trace as its own step, so replay is a plain
  type and a plain click and older traces replay as before. The list is the
  field's `aria-controls`/`aria-owns` target, or a `role=listbox` beside it,
  since many such fields carry no ARIA at all. No near match is ever picked,
  search boxes are left alone, and a `${...}` value is never written into the
  trace as a click target.

- **A recorded web step no longer depends on an id the page mints on each load,
  or on a field being focused.** Recording a field by an id such as
  `user-widget-location-6af44f6a60bf3` (a PHP uniqid, a UUID, a timestamp,
  React's `useId`) wrote a selector that matched nothing on the next load. Such
  ids are now skipped and the field is addressed the way an element without an
  id already is. And a field inside a dialog marked `aria-hidden="true"` showed
  in Chrome's accessibility tree only while it had focus, which is exactly when
  recording reads it, so its accessibility selector could never be replayed;
  that hint is no longer recorded. Together they made a recorded price
  calculator on Stadtwerke Flensburg's site fail on replay with "element did not
  appear".

- **A click that reopened a menu while recording no longer closes it on
  replay.** Recording is slower than replay: on Stadtwerke Flensburg the
  "Produkte" menu closed by itself while the model authored the next step, so
  the step reopened it before clicking "Haushaltsstrom". Replay, a second
  behind, still found the menu open, and the recorded reopening click closed it
  again, leaving the link under the page. When a click brings the step's next
  target within reach, recording now gives that click a guard, and replay runs
  it only while the target still cannot be clicked.

- **A web step waits for its page to finish loading before it acts.** A page's
  own scripts wire up its controls as it loads, and replay acts the moment a
  button exists. On Stadtwerke Flensburg, clicking the "Produkte" menu while the
  page was still loading opened it 1 time in 5; once the page had loaded, 5 in
  5. Recording never noticed, because a model-authored step takes seconds.
  Before a step clicks or types on a page that is still loading, it now waits
  until the page has loaded, at most 10 seconds and once per page.

- **A step's element gets more time while its page is visibly still loading.**
  Replay waits a step's recorded time, usually 5 seconds, for its element to
  appear. On Stadtwerke Flensburg the order portal showed only a loading spinner
  for longer than that, and replay gave up on the email field while the page was
  plainly still loading; recording never noticed, because a model-authored step
  takes seconds. Past a step's own time, replay now keeps waiting, up to 30
  seconds, once it sees a request in flight or a document that has not finished
  loading, including through a pause between requests, as that portal's spinner
  had. A quiet page that lacks the element still fails at the step's own time,
  and the message says when the page kept loading.

- **A web flow replays at the page size it was recorded at.** A visible
  recording window fills the screen, but a headless replay used Chrome's small
  default window, and sites lay out by width: Stadtwerke Flensburg, recorded
  full screen, showed its "Produkte" menu bar, and every headless replay got the
  phone layout with the menu folded away and failed there. A single-surface web
  flow that doesn't pin `browser.viewport` now records the size its page had,
  and every replay, headed or headless and on any screen, lays the page out at
  that size. A pinned viewport is kept as written, and traces recorded before
  this replay as they did.

- **rustix updated for RUSTSEC-2026-0486.** Its extended-attribute functions
  could mark unwritten memory as initialized when given a zero-length buffer.
  flowproof never calls them (rustix arrives through `tempfile` in the browser
  driver), but the engine moves from rustix 1.1.4 to 1.1.6, a semver-compatible
  release with the fix, so the OSV-Scanner check passes again.

## 0.23.33

- **Vision reads and fills table cells on a host terminal screen.** A mainframe
  screen over Citrix is a character grid whose tables are header lines over rows
  of input fields, and OCR reads such a table as column blocks - a value lost
  the row it belonged to, `XB30` beside `1` read as `2XB30`, and the cell
  grammar every other surface understands (`the "Stufe" column of the row
  containing "002"`) was silently ignored by vision, failing as "not found".
  Vision now finds the cell on the grid - the row by its anchor, the column from
  its header to the next, under the nearest header above - and reads only that
  box, closer. Typing into a cell clicks its first character and deletes once
  per character before typing, because a terminal field has no select-all and
  typing overwrites: `A12` typed over `Q089` used to leave `A129`.

- **Small text is read enlarged as well.** A terminal's thin 9px Courier read
  `XE30` for `XB30` and `Ahgabe` for `Abgabe`: OCR loses the strokes that tell
  letters apart on text that small. When a screen's text measures under 12px,
  vision also reads it enlarged with Windows OCR, and that reading leads; what
  the screen-size reading found stays matchable behind it, and screens of
  ordinary text are read once as before.

- **Vision starts on a fresh machine again.** The ocrs OCR models were
  downloaded from the S3 bucket ocrs first published to, which now answers 403
  to everyone: any machine that had never run a vision flow - a new laptop, a CI
  runner, a PC set up for Citrix - failed at the first step, told to place a
  file it had no way to get. Machines that downloaded the models earlier kept
  working from their cache, which hid it. The models now come from the ocrs
  author's Hugging Face repository, pinned to a commit so the bytes cannot
  change under a cached install, and an existing cache keeps working unchanged.

- **A failed database or API check no longer prints the secret it compared.**
  The UI checks keep a `${VAR}` as a reference in their failure messages, but
  SQL and API checks resolve their values before the probe runs, and the probe
  quoted what it held: `expected first column 'hunter2'`, `response body does
  not contain '<token>'`, a header's expected value, a url in a transport error.
  That text reached the terminal, `result.json`, and anything that shows a run.
  Their failure reasons are now masked against the step's own references, while
  recording and on every replay, so the message shows `${VAR}` where the value
  was.

- **A password typed inside an embedded frame no longer reaches the AI
  provider.** While recording, the engine describes the screen to the model, and
  it already left out the text of password fields on the page itself. Fields
  inside an iframe were described by a separate pass that kept every field's
  value, so a password typed into a framed login form was sent to the AI
  provider along with the rest of the screen. Password fields inside frames are
  now left out the same way, and an end-to-end test (`framed_scene_e2e`) keeps
  them out.

- **`pip install flowproof[mcp]` no longer accepts an `mcp` with known security
  advisories.** The extra asked for `mcp>=1.2`, so an install could resolve to a
  release whose server accepted bearer tokens issued for a different resource
  server, or whose HTTP client carried custom headers across a cross-origin
  redirect. It now asks for `mcp>=1.30,<2`. 1.30.0 fixes those, and the cap
  keeps a future 2.x, which the SDK has not been tested against, from arriving
  unannounced.

- **tokio updated for RUSTSEC-2026-0386.** `AsyncFd::new` and related
  constructors could violate I/O safety. The engine moves from tokio 1.53.0 to
  1.54.1, a semver-compatible release with the fix. Found by the new OSV-Scanner
  check (#793).

- **No GPL code in the build any more.** headless_chrome, which flowproof uses
  to drive the user's installed Chrome for web flows, generated its Chrome
  DevTools Protocol bindings at build time with auto_generate_cdp, a
  GPL-3.0-or-later tool. The patched copy flowproof builds from now commits
  those bindings instead: the same code, generated once from the same protocol
  files. auto_generate_cdp and six crates only it used are gone from the
  dependency tree, and the new cargo-deny licence check keeps GPL out.

## 0.23.32

- **A failed step now says what was expected and what was found, as data.**
  The only account of a failure in `result.json` was the `detail` sentence, so
  a tool that wanted to show "expected / found" side by side had to parse
  prose that changes wording between releases. A failed check now also carries
  `expected` and `found` on their own (`element text '8'` and
  `'Display is 9'`), and a step whose target never appeared names the target it
  looked for and the closest text on screen. Both follow `detail`'s masking: a `${VAR}`
  stays a reference and its reading is `<masked>`. The fields are additive and
  absent when a failure is not a comparison; database, API and spreadsheet
  checks keep their reason in `detail` only for now.

## 0.23.31

- **Recorded steps now remember which spec step wrote them.** A trace step had
  no link back to the line of `steps:` it came from beyond its intent text, so
  nothing could say which trace steps belong to "step 4" of a flow. Each
  recorded step now carries an optional `spec_step`, numbered the way a person
  reads the file: steps inside an `in:` block count one by one, and a `when:` or
  `repeat:` block counts once, with every step it produced carrying its number.
  The field is additive; traces recorded before it replay unchanged.

- **`flowproof run --from N --until M` replays part of a flow.** Testers write a
  flow a few steps at a time, and every run replayed it from the first step.
  `--from` and `--until` pick the spec steps to run, counted the way the file
  reads; the rest are reported skipped, `not selected`, and the report carries a
  `selection` field (also a `flowproof.selection` property in `junit.xml`) so a
  partial pass is never read as a full one. The run is refused before launch
  when the range is outside the flow, recorded nothing, or a selected step reads
  a capture an unselected step makes. A partial run writes no audit run record.

- **A web flow's browser can stay open between runs.** A browser flowproof
  launched always closed with its run, so running a flow from its middle started
  over at `url:`. `run --leave-open <file>` now leaves a visible browser open
  when the run ends, recorded in a private session file (DevTools bound to
  127.0.0.1, file `chmod 600` and refused otherwise); `run --attach <file>`
  carries on in it from the page it is on, without opening `url:` or applying
  `session:`; and `flowproof session close <file>` closes it and removes its
  profile. The kept browser runs in its own process group, so stopping a run
  does not take it down.

## 0.23.30

- **A step with `: ` in its text now says to quote it.** YAML reads
  `- Calculate 5+3 using the buttons: click 5, then +` as a key and a value, so
  flowproof rejected it as an unknown step key and followed that with every
  step form it knows. That was a paragraph of syntax for a typo, and none of it
  named the fix. No step keyword has a space in it, so a key that does is now
  reported as step text YAML split at its colon: the message quotes the start
  of the step and says to put the whole step in quotes. A misspelled keyword
  such as `assert_apy:` still lists the recognized forms.

## 0.23.29

- **A suite's `env_from` and `before_each`/`after_each` hooks no longer run without consent.** Running or recording a flow discovers the nearest ancestor `suite.yaml` and executed its shell through `sh -c`, so replaying a flow inside a folder you did not control — a shared bundle, a cloned repo — silently ran that folder's suite commands, even though `run` is otherwise billed as a side-effect-free replay. flowproof now refuses a suite's shell by default and names the exact command and the file it came from. Pass `--allow-exec` to `run`/`record`, or set `FLOWPROOF_ALLOW_EXEC=1` for non-interactive callers such as CI, to allow it once you trust the suite. Embedders driving their own suite (the Python binding) are unaffected.

- **Recording a flow no longer runs its `agent.command`, MCP server command, or Windows `app: { command }` without consent.** `record` spawns the programs a spec names — `agent.command`, each stdio `mcp.*.command`, and a Windows launch `app: { command, window_title }` — arbitrary executables the spec author chose, so recording a flow from a folder you didn't write ran that author's program. These now require the same consent as suite shell: `record` refuses them by default, naming the exact program, and runs them only with `--allow-exec` (or `FLOWPROOF_ALLOW_EXEC=1`). Replay is unaffected — it never spawns `agent.command`/MCP commands. (A Windows `app` command does relaunch on replay from the trace header; gating that path is a tracked follow-up.) `agent.url` and HTTP MCP servers, which flowproof does not start, are unchanged.

- **A healed trace can no longer point its review page outside the recording.** The `*.heal.html` diff located and embedded filmstrip frames using the recording-bundle path from the trace header, so an imported trace that set that path to an absolute location or one containing `..` could make the page reference files outside the recording bundle. flowproof now confines that path to the trace's own directory — it must be a relative path with no traversal — and a path that escapes simply yields no frames.

- **A machine with no browser says so.** A web flow on a machine without
  Chrome, Edge or Chromium stopped with `Could not auto detect a chrome
  executable`, which names a library's search rather than the person's next
  step, and `record --json` filed it under `flow_setup` as if the flow were
  wrong. It now starts with `no browser found`, names the browsers that work
  and the two ways to fix it (install one, or set `CHROME`), and `record --json`
  reports it as `failure.kind` `no_browser`. A `CHROME` that names a file that
  is not there is reported the same way instead of failing at launch. Chrome,
  Edge and Chromium installed per user (without admin rights), and Brave, are
  now found too; where a browser was already found, the same one is used.

## 0.23.28

- **`record --resume` picks up where a failed recording stopped.** A recording
  that failed at step 6 kept nothing, so recording it again asked the model to
  author steps 1 to 5 again. A failed recording now leaves the steps it got
  through in `<flow>.checkpoint.json`, and `record --resume` replays them (or,
  with no checkpoint, the existing trace's steps) and authors only from where
  they stop matching. Repair stays on, each replayed step is checked against the
  live app first, and a finished recording removes the checkpoint. The JSON
  result names what it resumed from (`resumed_from`). Flows that assert
  `assert_no_secret_leak` keep no checkpoint.

- **`record --repair-attempts` sets how many fixes the repair loop may try.**
  The loop was fixed at three model calls, and an engine-gap verdict's fresh
  retry started a second loop with three more, so one recording could ask for
  anywhere from one fix to six, and the progress line counted "attempt 1 of 3"
  twice. `--repair-attempts N` (1–10, default 3) is now the most model calls one
  recording makes, across both loops: the fresh retry spends what the first loop
  left and keeps counting from there. The loop still stops sooner when the same
  failure repeats or the model says a fix cannot help.

- **A repair retry replays the steps that already passed.** After the repair
  loop patched a failing step, it re-recorded the whole flow from the first
  step, asking the model to author every step before the failure again on
  every attempt. A retry now replays those steps as the failed attempt recorded
  them, checks each against the live app as `--reuse` does, and asks the model
  only from the patched step on. The progress line says how many it replays.
  The fresh retry after an engine-gap verdict is unchanged: it is meant to be
  independent, so it still records from the start.

- **The repair model is told which steps already ran.** For any recording
  failure other than a clarification request - an element not found, an
  assertion that did not hold - the repair prompt said no steps had completed
  before the failure, even when several had. The model took the flow for one
  that never got going and declined to patch the failing step on that basis.
  The prompt now names every flow step that passed.

- **`record --reuse` reuses web steps again.** Since web recording began
  putting an accessibility selector (role and name) first in each step, reuse
  rebuilt a step's target from that selector alone, could not, and quietly
  asked the model to author the step again. Every web step with an accessible
  name was re-authored on reuse, costing a model call each and saving nothing.
  Reuse now reads past that hint to the selector the step was recorded with, so
  a step whose target is still on screen replays with no model call.

- **SAP GUI comes to the front when a run starts driving it.** A headed
  browser is maximized and brought forward at launch, but an SAP session was
  only attached to, so a person watching the run could be looking at whatever
  window was on top while flowproof drove SAP behind it. Connecting now
  maximizes the session's main window and brings it forward, and so does every
  return to SAP in a run that also drives a browser. If Windows refuses to
  bring the window forward, the run carries on, since scripting drives SAP
  whether or not it is on top.

## 0.23.27

- Restore npm publishing with validated release credentials and the pre-build
  token check from #757. A fresh patch version avoids the staged Windows
  0.23.26 package that prevented the launcher release.

## 0.23.26

- **`author-from-doc` reads an ALM report that went through Word.** Exported
  to Word and printed to PDF, an HP ALM run report numbers its headings
  (`1.1.1.1 Step Name : Step 1`). The parser only looked for `Step Name :` at
  the start of a line, so it found no steps and refused a real ALM export as
  having none. Numbered headings now read, the page header that lands mid-step
  is dropped, a field mentioning "Actual" in its prose is no longer cut short,
  and steps come out in step-number order. A test-set report holds a run per
  test case, and drafting all of them into one flow would mix unrelated tests,
  so such a report is now read as separate test cases (the latest run of each,
  with each test configuration kept apart). `--check` lists them and
  `--test-case` names the one to draft, by its number, name or ID; without it,
  a report with several is refused rather than drafted as one.

- **A flagged draft step says what the document leaves out.** Every step
  `author-from-doc` could not map ended with "a keyboard-only action like
  Enter may be the cause", a guess carried over from drafting from screen
  recordings. Documents are flagged for other reasons: no URL or menu path,
  a value they don't name, an unlabelled button. The guess sent the reader,
  and the live authoring agent at `record` time, after a key press. The
  flagged step now ends with the document's own gap instead, e.g. `Observed:
  select the desired plant — does not specify which plant`.

- **A document step that holds several actions drafts as several steps.**
  ALM steps often read "select the plant, then click Save". `author-from-doc`
  flagged such a step whole whenever one of its actions was vague, so the
  concrete "Press the "Save" button" was lost in the flag too. Each action is
  now judged on its own and drafted in order: the concrete ones as real steps,
  only the vague one flagged. The Expected outcome still follows the step's
  last action. Splitting doesn't license inventing: an action that needs a
  URL, path, label or value the document doesn't give is flagged, not filled
  in with a guess.

- **`author-from-doc` drafts several test cases of a test-set report in one
  go.** Repeat `--test-case`, or give `--test-case all`. `--out` is then a
  folder, and each test case gets its own flow, named after it: the name
  without the ID, unless two would then be the same. Before, each test case
  of a 17-run report took a separate command, each re-reading the PDF.
  - A test case the model fails on is reported, and the rest are still
    drafted. The command exits 1 when some failed, 2 when none were drafted.
  - Nothing is drafted if any file it would write already exists, so a rerun
    can't replace drafts someone has started editing.
  - Progress reads `drafting test case 3 of 17, step 2 of 6`.
  - `--json` returns `{"drafts": [...], "failed": [...]}`.
  - One `--test-case`, or none, works as before.

- **A replay checks a single-surface flow's login user.** A multi-surface
  flow already stopped when a surface's `login.user` no longer matched the
  recording. A single-surface flow didn't check at all: change `login.user`
  from `clerk` to `approver` and `run` replayed a clerk's walkthrough as the
  approver, passing or failing on that user's authorisations with nothing to
  say the identity had changed. It now stops with "The login changed. Record
  this flow again." when the user differs, or when the `login:` block was
  removed. A new password needs no new recording, and a recording whose
  header names no user, made without a login or before 0.14, is not checked.

## 0.23.25

- **The model recording a step is told what the earlier steps did, not only
  what they said.** A computer-use model keeps the actions it took in its
  context. flowproof told the model authoring a step only the wording of the
  ones before it - "Work out 7 plus 8" - so a follow-on step such as "now
  multiply it by 3" or "close it" had to be worded as if nothing had happened.
  Each earlier step is now listed with what it did: which controls were
  clicked, what was typed, what was remembered (by name; a `${...}` value and
  a remembered value are never shown), at most twelve actions per step. Only
  recording changes: the trace format is the same and replay still makes no
  model calls.

- **A check that finds its element by the very text it expects is flagged.**
  `assert: Verify that the calculator displays "8"` on `app: vision` was
  recorded as "the element reading 8 shows 8". That always holds, so on replay
  it passed with the display showing 5, by matching the keypad's 8 key. It was
  a false green that nothing reported. `record` now warns on such a step
  (`WARNING: step N: … it cannot fail`, and as the step's `warning` in
  `--json`), the same way it already warns about a `page shows` that held
  before the steps it follows. It is a warning, not a refusal: check a value
  no key or label on the screen also shows, or name the element some other
  way.

## 0.23.24

- **A rejected model API key is reported as a key problem.** When the provider
  answered 401 or 403 (an expired, revoked or wrong key), `record` filed it as
  an `authoring` failure. Its hint asked for the step to be reworded, and
  before giving up it spent a repair attempt and a fresh retry, each hitting
  the same refusal. Neither could ever succeed. A refused key is now its own
  failure kind, `model_auth`. The message names the provider ("Anthropic
  refused the API key (http status 401)") and keeps the provider's
  explanation. The hint says to set a working key with `flowproof config ai`,
  and the recording stops after the first refused call with no repair or
  retry.

## 0.23.23

- **`app: vision` grounds like a computer-use agent, and is measured doing
  it.** Vision found a control only if OCR read its text. A button drawn as an
  icon, a key drawn as strokes (`=`, `−`, `÷` on Windows Calculator), or a
  label that repeats on the page (Settings shows "Windows Update" as a heading
  above the nav item of that name) was missed or, worse, clicked in the wrong
  place. And nothing measured how often. A grounding benchmark now does
  (`examples/vision_bench`, `scripts/vision-bench/run.ps1`). It asks the
  window's own accessibility tree for the answer, checks whether `Click
  "<name>"` lands inside the named control, and runs on eight desktop apps.
  Pixels alone scored 26%. Four changes, borrowed from how Microsoft's UFO2
  and the frontier computer-use agents work, raise that:

  - On a local window, vision now also reads the accessibility tree, as UFO2
    does. A control the tree names exactly is the target, unless another
    window is drawn over it, in which case the text on screen wins. With the
    tree, the benchmark scores 100% on seven of eight apps, with no wrong
    clicks. A Citrix or RDP client reports no tree, so vision stays
    pixels-only there.
  - Operator keys are recognised by their shape: `=` is two bars of one width,
    `÷` a bar between two dots. Pixels-only, Calculator now computes `9−4=5`,
    `÷5`, `×7` and `+3` by clicking.
  - Reading is done by two OCR engines, merged. Windows' own engine reads
    interface text faster, and `ocrs` reads the lone glyphs Windows drops.
  - A field addressed by its label lands inside the box drawn there, not at a
    fixed offset.

  Vision also gains `drag` and `hover`, and waits for the window to stop
  changing before it reads a target. Recording a vision step sends the model
  the screenshot as well as the OCR'd element list, so it can see which of the
  listed elements the step means.

- **`app: vision` reads and clicks its own window, not the one in front of
  it.** Vision captured the screen where its window was and injected input
  there, but never confirmed the window was in front: Windows refuses
  `SetForegroundWindow` to a process the user is not working in, which is
  flowproof whenever it is started from a terminal or an IDE, and the refusal
  was ignored. A Calculator flow started from a window covering Calculator
  OCR'd that window's sidebar and reported `5` as not on screen - a likely
  reading of "vision struggles with a simple calculator". Vision now lifts the
  foreground lock when Windows refuses, waits for the window to finish
  painting before its first read, raises it again whenever another program
  takes the foreground mid-run (its own popups and menus are left alone), and
  fails naming the window in the way when it still cannot. Capture also stops
  taking in the strip behind a window's invisible resize border, where OCR
  read stray letters that were not the window's own.

- **`app: vision` clicks again when its click went nowhere.** A computer-use
  model looks at the screen after every action and tries again when nothing
  happened. Replayed over pixels, a click a slow remote session swallowed
  passed silently, and the step after it failed for a reason that was not its
  own. Now the pointer rests on the target first, so its hover tint is in the
  frame before the click, and for 1.5s after the click anything more than a
  blinking caret changing counts as the click answered. If nothing changed,
  the click is made once more. Only once, and it never fails the step: `0` on
  a Calculator already showing 0 rightly changes nothing, and pressing a
  toggle again before a slow app draws it would undo it. Such a click costs
  about three seconds and is logged under `FLOWPROOF_VISION_LOG`. Double and
  right clicks are not repeated.

- **`app: vision` reads a keypad key by key.** OCR grouped every word on a row
  into one line, so Windows Calculator's keypad row `7 8 9 ×` - four buttons
  with gaps several glyphs wide - was recognised as `8 9X`: the `7` lost
  across the gaps, and the `8` reachable only as part of a phrase. A row is
  now split wherever its words stand further apart than any words of one
  phrase, so a keypad's keys, a toolbar's buttons and a grid's columns are
  each a line of their own. A thin glyph alone on a key, like Calculator's
  `1`, is too slight for the text detector at screen size: a target that is
  missed is now looked for again in the same frame read at two and then three
  times the size, each lone glyph given the margin a line of text would have.
  And a frame already read is not read again - one step reads the screen
  several times (reveal, wait, act), which cost a replayed Calculator flow a
  minute and a half of re-reading; it now replays in eleven seconds.

- **`app: vision` clicks the Calculator key it was asked for, not one that
  looks like it.** Four matches clicked the wrong thing: `1` matched the `1/x`
  key by prefix, `×` matched the italic `x` of `x²`, `5` matched the
  Keep-on-top icon OCR read as `5` (switching Calculator to compact mode), and
  `0` and `×` matched the window's own maximize and close buttons - the last
  closed Calculator mid-flow. A one- or two-character anchor now never matches
  by prefix, is looked for as a key of its own at every scale before it may
  match inside a phrase, and the caption buttons are never a target; `×`
  matches the `X` OCR reads it as, and a thin `1` the `I`. `Type 12+30=` is no
  longer failed for not showing `1230`, a model's `*` is typed rather than
  refused, and a key OCR cannot read at all - Calculator's `=` - fails saying
  so, and that `Type =` presses it.

- **`app: vision` clicks the name it was asked for before one that merely
  begins with it.** In File Explorer, `Click "ssis_pc_data"` opened the
  project file `ssis_pc_data.dtproj` instead of the folder: OCR had read the
  folder as `ssis_ pc_ data`, with spaces after its underscores, and a prefix
  match on the name as written was tried before any looser whole match. Every
  whole match - as written, ignoring case, ignoring edge punctuation, ignoring
  the spaces OCR inserts - is now tried before any prefix, so a prefix is
  reached only when nothing on screen is the name itself.

- **A flow recorded over pixels clicks the "Home" the model picked, not the
  first one on screen.** A computer-use model tells two things of one name
  apart by where they are; `app: vision`'s recording scene offered every
  `Home` in File Explorer - breadcrumb, navigation pane, search placeholder -
  as the same `text:Home`, so whichever one the model chose was recorded as
  the first, and replay clicked that. A text shown more than once, and an icon
  drawn more than once, are now offered once per place with their ordinal
  (`nth:2:text:Home`), counted the way replay counts; the recorder turns that
  into `the 2nd "Home"`. Live, every one of the 51 repeated entries on four
  desktop apps replays onto the entry the scene described.

- **`Click the "5" button` is a click, and vision can click inside a phrase.**
  The grammar refused a `Click` with a role noun after its label, though that
  is how people write it and `Press the "Save" button` always took one. On
  `app: vision` a step the grammar refuses goes to the model, and the model,
  shown a Calculator keypad row as the one OCR line `7 8 9 ×`, answered with a
  click a third of the way along it - which the vision driver refused as
  "clicking at an offset is not supported by this driver". The simplest
  calculator flow failed on its first step. `Click` now takes an optional
  `button`, `link`, `tab`, `key` or `icon` after the label, which never
  changes what resolves, and vision performs a click at a point inside the
  matched text's box.

- **Windows Start no longer needs an OCR guess.** Vision flows can target the
  visible four-pane taskbar logo, resolving it again during replay after the
  window moves or scales. Missing or ambiguous logos fail without clicking
  nearby text; the Citrix title is marked non-actionable in the scene.
  Standalone Meta/Win/Windows key steps now reach the Windows key mapping.
  Live Citrix forwarding and capture still need validation on the Windows demo
  machine.

- **Start detection now covers the compressed glyph from the Citrix demo.** A
  stricter foreground threshold preserves the gaps between its four panes, and
  alignment tolerances scale with pane size. Tests retain only the sanitized
  Windows glyph from the screenshot and exercise three scales. A
  recording/replay test checks that the menu actually opens after the click,
  and fails with the icon removed. The synthetic icon label is not accepted as
  readable text.

- **Model-authored shortcuts now reach native input as keys and modifiers.**
  `Control+l` was passed as one literal key name, so opening a browser address
  bar in Citrix failed with “no virtual key”. Model actions now use the rule
  grammar's chord parser and reject malformed shortcuts before execution.
  Standalone `Meta`, `Win` and `Windows` also map to the native Windows key.
  These fixes do not change Citrix's own local-versus-remote key forwarding.

- **The vision grounding benchmark stops scoring vision for refusing what it
  should refuse, and asks for a Calculator key by what it shows.** A window's
  system menu and its Minimize, Maximize and Close buttons were in the answer
  key, so every window lost three or four controls to a refusal that is right
  - a step never means the chrome, and OCR reads its glyphs as `0` and `X`.
  They are left out now, by name and place, so File Explorer's tab buttons in
  the title bar still count. And a memory or reciprocal key is asked for as an
  author sees it - `M+`, `MS`, `1/x` - not as "Memory add", which no pixel
  spells. A split button reported as two controls of one name - File
  Explorer's breadcrumb `Home`, its icon and its text - is one control of the
  key, as it is one word on screen. Pixels-only name accuracy on five desktop
  apps reads 33% (Calculator 73%); the rest is mostly icons, which a model
  reaches through their `icon:` names in the scene, and which this score
  cannot ask for by name.

## 0.23.22

- **`app: vision` scrolls to find what is below the fold.** Pixels-only mode
  read the one frame the window showed and never scrolled, so every field
  below the first screen of a form was "not present on the current screen" -
  five of six flows translated from Cypress's kitchensink failed on it before
  reaching anything else, and a long Citrix form fails the same way. A click,
  type, clear or read now looks for its text by turning the mouse wheel a page
  at a time, down to the bottom and back up to the top, and acts where it
  finds it; replay runs the same search from the same starting page, so it
  stops in the same place. Existence checks still read only the current frame,
  because auto-wait polls them and a poll that scrolled would move the page
  every tick. `scroll to top`, `to bottom` and `into view` now work on vision
  surfaces as well. Recording does the same before the model is asked: a
  step's quoted label that is off screen is scrolled into view first, because
  a model shown only the visible frame reported the field missing and stopped
  the recording before the driver could look.

- **A recorded vision flow replays when its target is below the fold, or OCR
  reads its case differently.** Replay waits for a step's target to exist
  before acting, and that wait is a pure read of the visible frame - so a
  target the recording had scrolled to timed out there, before the action's
  own search could run. The wait now asks the driver to reveal the target once
  before polling and once before giving up, never on every poll; only `app:
  vision` does anything with it. Separately, a field recorded as
  `Fake@email.com` read back as `fake@email.com`: vision anchors now fall back
  to a case-insensitive match, as every other kind of anchor already did, with
  an exact-case match still preferred. And a vision clear now clears: it is
  recorded as typing nothing over a selected field, which left the old value
  selected and still on screen.

- **Recording a vision step finds a field below the fold before checking it is
  there.** The recorder checks that a step's target exists before acting, and
  for a pixels-only surface that check sees only the visible window - so once
  vision steps were performed straight from the grammar, every field further
  down a form was "not found" before anything scrolled. Recording now brings
  the target into view first, as replay already does; nothing changes for
  other apps.

- **`app: vision` types into a field that sits below its label.** Vision typed
  beside a field's label - the SAP GUI layout - and most web forms put the
  label above the box, so the click landed beside the label and the value went
  nowhere. When a typed value does not appear beside its label, recording now
  types it below and keeps whichever the screen showed worked, so the trace
  says where the field is and replay goes straight there. A value from a
  `${...}` reference, which a masked field never shows, follows the layout its
  form has already shown rather than being typed twice. The point below a
  label also moved down to one label-height under it: half a height landed
  just above the input box.

- **A field below its label is clicked in its middle, whatever height OCR
  gives the label.** Vision aimed one label-height under a label, and a
  label's height is whatever OCR measures it to be: it measured `Describe:` at
  10 pixels, and the click fell in the gap between the label and its box, so
  the value went nowhere. It now aims one and a half line-heights under the
  label, with the height floored at 14 pixels - the middle of where an input
  box sits.

- **A vision Clear clears the field, not the space beside its label.**
  Recording learns that a form's fields sit below their labels when a typed
  value only arrives there - but only typing used it. A Clear on the very
  field just typed into still clicked beside the label, selected nothing, and
  left the value in place. A Clear now follows the layout its form has shown,
  and the trace records it so replay clears the same place.

- **A vision type step fails when its value never reaches the field.** Pixels
  give no way to read a field's value, so a click that missed the box - a
  label above its field, an autofill popup holding focus - typed into nothing,
  and the step passed anyway; one such flow replayed green while its field sat
  empty. After typing, `app: vision` now checks that the value appears on
  screen more often than it did before, so a page that already prints the
  value elsewhere cannot vouch for it, and fails the step with the reason when
  it does not. A value typed from a `${...}` reference is not read back,
  because a masked password field never shows what was typed.

- **A bare `Type X` on `app: vision` fails when the text never appears.**
  Typing into whatever has focus was the one kind of typing vision did not
  read back, so after a double-click that failed to open its input, `Type
  Zebra42` typed into nothing and passed. It is now read back like typing into
  a named field, by the value's first characters rather than its last - the
  ones that sit against the text cursor, which OCR reads poorly. That also
  makes a separate `page shows` for text just typed unnecessary. A value from
  a `${...}` reference is still never read back.

- **`app: vision` reads past a blinking caret and keeps its clicks inside the
  window.** A text caret blinking beside freshly typed text merges with its
  last characters - `Quokka77` read as `Quokka/` - so a check for the value
  just typed failed against a field that held it. Text checks and the
  typed-value read-back now capture twice, half a blink apart, and judge both
  readings; a screen that is not blinking still costs one OCR pass.
  Separately, a search stops as soon as a label is on screen, which could
  leave the field below it past the window's bottom edge and the click outside
  the page; an action point off the frame now scrolls a couple of lines and
  looks again.

- **`app: vision` can check and uncheck a box.** Pixels give no checkbox state
  to read, so vision refused every checkbox step. It now sets a box by
  watching it: it clicks the label and looks at the box beside it - a tick,
  dot or fill appearing is checked, disappearing is unchecked - and if the
  click went the wrong way, because the box already held the wanted state, it
  clicks again and confirms it came back. A click that changes nothing visible
  is refused with the reason rather than assumed, since a disabled box, a
  radio button already selected and a missed click look the same. Asserting a
  box's state is still not something pixels can answer on their own.

- **`app: vision` can double-click and right-click.** Both refused with "not
  supported by this driver", so a flow that edits a cell by double-clicking
  it, or opens a context menu - common in SAP GUI and grid-heavy apps
  published through Citrix - stopped at that step. They now land on the
  matched text the way a click does, with the two presses of a double-click
  well inside the system's double-click interval.

- **A vision label ending in a colon is found when OCR drops the colon.** OCR
  read the label `Describe:` as `Describe`, and since an anchor had to match
  its text exactly - case aside - the field could not be found anywhere on the
  page. Labels that end in a colon are the norm on SAP screens and business
  forms. As a last resort after an exact and a case-insensitive match, an
  anchor now also matches with punctuation at the edges of words ignored; an
  exact match still wins, and punctuation inside a word still counts.

- **`page shows` on `app: vision` forgives what OCR does to punctuation.** A
  greeter page reading `Hello, Ada!` came back from OCR as `Hello Adal`, so
  `page shows Hello, Ada` failed against an app that had done exactly the
  right thing - and a Citrix stream's compression makes such misreads more
  common, not less. On a surface whose text is recognized from pixels, a
  positive `shows`/`contains` assertion now also matches with punctuation
  stripped from the edges of words and case and spacing ignored. It never
  reaches inside a word, so `$10.00` cannot match `$1000` and `1,000` cannot
  match `1000`; it never applies to `does not show`, an equality or a count;
  and record and replay ask the same question of the driver, so a recording
  cannot pass an assertion its replay would fail.

- **A vision recording performs the steps it can read, and says when a check
  cannot fail.** On `app: vision` the model is shown only OCR'd text: for a
  step naming a quoted label it can only produce the anchor the grammar
  already reads, and what it added was doubt - after a double-click that
  visibly opened an input it refused a bare `Type` as "the previous step left
  a problem", and it refused to type into fields it could see only as their
  labels. On vision a step the grammar reads completely is now performed as
  written; anything else still goes to the model. Separately, a type step
  whose value never reached its field replayed green, because the page also
  printed that value in a code sample and `page shows` matched it there. When
  a vision check's text was already on screen before the actions it follows,
  recording now warns that the check cannot fail if they do nothing.

- **Model-authored steps work on `app: vision`.** The authoring model is told
  to copy a listed element's token into quotes, and a vision screen lists
  nothing but `text:` tokens - yet only `css:` and `id:` were unwrapped from a
  quoted label. Every clear, check, select or hover a model wrote for a vision
  flow came out as a target named `text:Email`, which matched nothing on
  screen, and the step was rejected as naming an element that was not listed
  even though it was. `text:` is now unwrapped like the others.

- **`app: vision` works on any monitor and at any display scaling.** Vision
  captured the primary screen and cropped the window out of it, and moved the
  mouse on a grid over the primary screen only - so a Citrix window on a
  second monitor was read wrongly and clicked somewhere else, and one left of
  the primary could not be reached at all. It now captures the window's own
  rectangle wherever it is on the desktop, and mouse moves span every monitor.
  Separately, the process never declared itself DPI aware: at 125% or 150%
  scaling Windows hands an unaware process scaled window rectangles while its
  screen captures stay physical, so the two disagreed. Vision now declares
  per-monitor awareness before it looks at anything.

- **Keyboard input reaches a Citrix or RDP session.** A remote-display client
  forwards keyboard input by scan code, and flowproof sent none: key presses
  went out with a scan code of 0 and typed text as Unicode packets, which
  carry no key at all - so in a Citrix session typing and keys could simply
  vanish. Every injected key now carries its real scan code, with the extended
  flag on arrows and navigation keys so they are not read as their keypad
  twins, and `app: vision` types text as the key strokes a keyboard would
  make, falling back to a Unicode packet only for a character no plain key
  produces. Local apps read the same virtual keys as before.

- **`FLOWPROOF_VISION_LOG=1` shows where a vision run clicked.** A pixels-only
  run leaves no DOM to inspect afterwards, so when a Citrix flow typed into
  nothing there was no record of which text it had matched or where its click
  landed. Setting the variable prints each match with its box, the point acted
  on, every scroll and nudge, and the typed-value read-back counts. It never
  prints the typed text or anything derived from it, since a value may be a
  password.

- **Automatic repair no longer changes what a check expects.** Told never to
  weaken an assertion, the repair model still rewrote a vision flow's correct
  `page shows Hello, Ada` to `Hello Ada!` - what OCR had misread on the page -
  and saved it to the flow file. A repair that edits an expectation until it
  matches is the very failure a test exists to catch. Repair now refuses any
  patch to an `assert...:` step and says so, leaving the flow as written; it
  can still give a check longer to come true, and it still fixes the steps
  that act.

- **`record --json` says where a recording failed and why.** A failed
  recording printed JSON only when a step needed clarifying. Every other
  failure left a single line on stderr, with no step and none of the app's own
  words, so a caller had to scrape it. Now every failure prints one object.
  `error` is the message, and `failure` gives its `kind`, the `step` that was
  running (number, the `sNNNN` id the progress line printed, and its intent),
  what the app was showing as `screen`, and a `hint` saying what to try. On
  SAP, `screen` names the window title, the transaction, the program and
  screen number, the status bar message with its severity, and any popup open
  over the screen. A step SAP refused with an error on its status bar is
  reported as `rejected_by_app`, and the hint quotes SAP's message. Failures
  before recording starts (the flow does not load, or the driver cannot start)
  use the same shape.

- **`Alt+F4` closes a SAP window.** Two things stood in the way. When the
  model chose the key itself, its `"Alt+F4"` went to the driver as one key
  name with no modifiers. A `Press Alt+F4` step split it correctly; the
  model's own key press did not. And even split, SAP refused it: its scripting
  key table has no Alt chords, so every SAP flow that closed a window that way
  stopped with "no virtual key for 'Alt+F4'". The model's key press now goes
  through the same chord grammar as a spec step, and on SAP `Alt+F4` closes
  the active window natively, the modal on top first, as the keystroke would.

- **The default models now match flowproof desktop.** With no model
  configured, the engine authored with `claude-sonnet-5` or `gpt-5`, while
  flowproof desktop had moved its defaults to `claude-opus-5-5` and
  `gpt-6.1-sol`. The same provider and key gave a different model depending on
  whether the CLI or the app set it up, and the trace header recorded
  whichever one it was. The engine's defaults are now `claude-opus-5-5` for
  Anthropic and `gpt-6.1-sol` for OpenAI, the same as the app's.

## 0.23.21

- **One screenshot per step.** `--recording-detail full` (the default)
  captured a frame before and after every step, plus a click frame with
  `--highlight-cursor`, so most steps had two or three near-identical
  screenshots. It now captures one: the screen as the step left it, or the
  highlighted click when `--highlight-cursor` is on. `low` and `off` are
  unchanged.

- **`app: fiori` records as a web app.** A Fiori launchpad is a web app, and
  the engine only knew it as `web`. The desktop app writes `app: fiori` for
  every Fiori flow and surface, so each one failed before it started: "unknown
  app 'fiori'" for a flow, and "`url:` … means nothing for `app: fiori`" for a
  surface. No Fiori flow made there could be recorded or run. `fiori` is now
  read as `web` wherever `app:` is written, alone or on a surface, and the
  trace records `web`, so replays and existing traces are unaffected.

- **A `record` that started SAP Logon no longer looks busy until SAP is
  closed.** When no SAP Logon was running, flowproof started one that
  inherited flowproof's own stdout and stderr. flowproof finished and exited,
  but anything reading its output (flowproof desktop, a CI step, a `| tee`)
  waits for the pipe to close, and SAP Logon still held it. The run sat at
  "running" with the trace already written, and cancelling could not stop a
  process that had already exited. SAP Logon now starts with none of
  flowproof's handles, so the output closes when flowproof exits.

## 0.23.20

- **Draft a flow from an outcome and the app's code.** Exploring a live app
  toward an outcome means guessing how it is navigated, which is exactly what
  the app's source already spells out. `flowproof author-from-code <repo>
  --goal "…"` has a model pick the files that matter (routes, pages, labels,
  message bundles) and draft steps from them, each citing the `path:line` it
  rests on, so the draft can be reviewed against the code instead of trusted.
  Dot-files such as `.env`, dependency folders and anything the root
  `.gitignore` names are never read or sent; what the code cannot settle, such
  as sign-in credentials, is flagged rather than guessed. Experimental, and a
  draft like `author-from-doc`: `flowproof record` still proves it on the live
  app.

- **`heal` now applies the proposal you reviewed, and re-records with the
  flow's values.** The only way to apply a heal was `--apply`, which
  re-records and applies the new result. Re-authoring can come out differently
  the second time, so what landed in the trace was not always what the
  reviewer had looked at. `heal --apply-proposal` copies the existing
  `.proposed.jsonl` over the trace without touching the app, and the PROPOSED
  hint now points to it. Heal also ignored the flow's values: it had no
  `--vars`/`--var` and didn't read the sibling `.values.yaml`, so a flow whose
  URL or data came from `${VAR}`s could not be healed at all. It now loads the
  flow the same way `record` does (values, suite context, identity) and takes
  `--headed`/`--headless`.

- **A trace step can now carry what its target was, not just how to find it.**
  A recording remembered the selector for each step but nothing about the
  element it resolved to, so a selector that still matched after the element
  changed meaning replayed green, and a reviewer could not tell a dropdown
  from a text box. Steps gain an optional `observed.fingerprint` (kind, name,
  label, page or window title, app), written when an adapter describes its
  target. It is evidence, never a locator, so every existing trace replays
  exactly as before, and it holds labels, never values: a field containing a
  value one of the flow's `${VAR}` references resolves to is dropped at record
  time rather than stored. The web and SAP adapters fill it in next
  (plans/014).

- **Web recordings now say what each target was.** A web step recorded its
  selector and nothing else, so `#make` looked the same in a trace whether it
  was a dropdown or a text box, and a page's title was known only if a step
  asserted it. The web adapter now fills `observed.fingerprint` for every
  plain target: the tag and input type or role, the `name` attribute, the
  label (a form control's `<label>`, its accessible name or placeholder, or a
  button's or link's own text), the page title and the origin. It never reads
  an input's value, a textarea's content or a select's options, so a trace
  gains a description of the page, not its data. Existing traces are unchanged
  until re-recorded.

## 0.23.19

- **`flowproof export` hands a SAP GUI or web recording to Tosca.** A flow
  recorded in flowproof had no way into Tosca except rewriting it by hand, so
  the recording stopped being useful the moment a team's regression suite
  lived there. `flowproof export --format tosca-json` now writes the test-case
  JSON the Automators Tosca migrator imports, from a trace or a flow spec:
  transactions become `StartTransaction`, a web flow's URL becomes
  `NavigateBrowser`, scripting ids become `RelativeId`, DOM ids become
  `html id`, and checks become `Verify` or `Exist`. A step Tosca cannot
  express, such as a page-wide text check or a web target with no DOM id, is
  named on stderr instead of being dropped, so the exported test never
  quietly checks less than the recording did.

- **`flowproof config sap`/`config fiori` can now clear a stored field, or a
  whole profile.** Both commands had every setter flag but no way to unset one
  once stored, so a terminal-only setup (CI, a headless machine) could not
  decommission a SAP or Fiori password short of hand-editing `config.yaml`.
  Each field now has a matching `--clear-*` flag, and `--clear-all` removes
  the whole `sap:`/`fiori:` block in one call. Pairing a clear flag with any
  setter on the same command is rejected outright, the posture `config ai`'s
  clear flags already took.

- **`doctor --fiori --json` no longer reports its pre-login caution as a
  `warn` check.** The heads-up that a real credential is about to be submitted
  was recorded as a `login` check with status `warn`, so every successful
  login came back as two `login` entries and anything summarising the report
  (the desktop app's "passed, with notes" banner) read a clean login as a
  problem. The caution still prints before the attempt in human output, and
  `--json` now carries one `login` check, the verdict.

## 0.23.18

- **A plain step that needed a second screen now ends only when the model says
  it is complete, and a missing `${VAR}` fails without a repair run.** A login
  step clicked "Send code", the page refused it, the model sent it again and
  stopped, and the step recorded green without ever signing in. Once a step
  has been continued, the engine now reads the screen once more and asks
  whether anything remains, so a reply that simply stops no longer ends the
  step. A recording that failed on an unset `${VAR}` (or an app it cannot
  drive) also ran the repair loop and then a full fresh retry, doubling the
  wait for an error no retry can fix; those failures are now reported at once.
- **Live step progress names the failing step while recording, and fallbacks
  while replaying.** With `FLOWPROOF_PROGRESS=1`, `record` now prints one
  stderr line per finished flow step, in the `  [PASS] s0003 Log in (812 ms)`
  shape `run --json` already uses, and a `[FAIL]` line for the step an error
  stopped it at. Before, a driver error such as an unknown key said nothing
  about which step raised it. A replay's live step line now ends in
  `(matched via <tier> fallback)` when a fallback selector found the target,
  as the human verdict line does.
- **`heal --from-run` repairs only the steps you name with `--step`.** A
  reviewer can accept some fallback repairs and leave others; a step the run
  did not reach through a fallback is refused rather than silently skipped.

## 0.23.17

- **A web flow without `url:` records reliably with a model configured.**
  0.23.16 let such a flow start on a blank page, but the model saw an empty
  page and sometimes blamed a previous step that did not exist, and a
  `Go to` it shortened to `/path` was refused. `Go to <full address>` (or
  `${VAR}`) on the blank page is now performed without the model, a step that
  names no address says at once what to write, and a relative `Go to` after a
  page is open resolves against that page and is recorded in full, so replay
  lands on the same page.

## 0.23.16

- **A web flow no longer needs a `url:`.** Recording refused a web flow without
  one, even when its first step was `Go to https://…`, so a flow that visits
  several sites had to pretend one of them was the start. Without `url:` the
  browser now opens blank and the steps navigate: `Go to <full address>`, or a
  plain step such as "open https://… and sign in". A relative `Go to /path`, or
  a step that looks for something before any page is open, says what to write
  instead of reporting a missing element.

## 0.23.15

- **A degraded run can be healed without re-recording it.** `heal` always
  re-authored the whole flow against the live app, so fixing one step that
  had passed on a fallback selector meant driving the app again, sometimes
  calling a model, and reviewing a diff of every step that came out
  different. `heal --from-run <run>` reads that run's `result.json`, moves
  the selector that matched to the top of each degraded step's ladder and
  leaves every other line of the trace alone. It still only proposes until
  `--apply`.

## 0.23.14

- **A check no longer stalls a web flow that keeps a connection open.** Before
  judging a text check, and before authoring a step while recording, the web
  driver waits for the page to finish loading, and it treated any open request
  as loading. A long-poll, an event stream, or a request whose finish event
  never arrived stayed open for the life of the page, so every text check waited
  out the 30-second ceiling while re-reading the whole page, and a recording
  could take minutes. An open request now counts as loading only for its first
  5 seconds, and event streams, sockets and media never count.

## 0.23.13

- **`author-from-doc` can be driven by a tool.** `--check` reads the PDF and
  reports how many steps it holds without a model call, so a caller can reject
  an unreadable export before spending anything. `--json` reports the written
  files and every drafted step with its kind, so a flagged or out-of-scope
  step can be shown to a person without reading the `# TODO` comments back.
  Progress (`drafting step N of M`) now goes to stderr. It also now sees a
  model saved with `flowproof config ai`; before, only environment variables
  worked.

- **The authoring model now sees a field's `title` as its name.** The scene
  labelled each element from its `<label>`, `aria-label`, `aria-labelledby` or
  placeholder, and skipped `title`. SAP WebGUI names many fields only by their
  title, so the model saw them unnamed, and an agent writing a flow could only
  address them by id: `css:input[title='Purchase Order']` where a person would
  write "Purchase Order". `title` is now the last fallback, in the page and in
  same-origin frames, so an explicit name still wins.

- **An API step can keep what it fetched.** `assert_api` could check a
  response but not use it, so fresh test data from a service had to be
  fetched outside the flow and passed in by hand. `capture:` now keeps
  scalar values from a passing response as `${captured.<name>}`, and a
  request can send earlier captures on. It runs on every replay, so each run
  gets fresh values; the trace keeps names and paths, never values.

## 0.23.12

- **A `repeat:` loop is decided at replay too.** 0.23.11 made `when:` a
  replay-time decision and left `repeat:` frozen at record, on the argument
  that the pass count is a fact about the recording. For a list the app
  fills, it is not: a queue that had three items on the recording day and
  seven today must be walked seven times, and a flow that stopped at three
  was not testing the app in front of it. Steps inside a `repeat:` now carry
  the condition, the bound, and their pass number; replay keeps the recorded
  pass that took the most branches as the body, reads the condition before each pass, runs the
  body until it holds, and fails at `max:` by name. Passes beyond the first
  report with a `.2`, `.3` suffix on the step id. Traces without the field
  replay flat, as before. Only the outermost loop is re-decided; a nested
  `repeat:` stays part of the recorded body.

## 0.23.11

- **A `when:` block is decided at replay, not frozen at record.** `when:`
  read its condition once, while recording, and the trace kept only the
  steps that ran - so a flow that dismissed a banner on the day it was
  recorded failed on every day the banner did not show, and the failure
  read as a regression. That rule is right for `repeat:` (the pass count is
  a fact about the recording) and wrong for an optional block. Steps inside
  a `when:` now carry the condition as `guards`; replay reads it once per
  block with no auto-wait, runs the block if it holds and otherwise skips it
  with the condition named in the report. Traces without guards replay
  exactly as before. The numeric comparison stays record-time for now.

## 0.23.10

- **Recording no longer looks idle while it prepares or retries.** Desktop callers can opt into progress events on stderr, including repair-model waits and fresh-start retries. JSON results on stdout and ordinary CLI output stay unchanged.

- **The package now calls itself beta.** The PyPI classifier moves from
  `3 - Alpha` to `4 - Beta` and the SDK README says the same. Record→replay,
  model-grounded authoring, healing, suites, run recordings and the MCP server
  are in daily use and tested in CI; interfaces may still move within the
  contract in `docs/compatibility.md`.

## 0.23.7

- **Human-written checks reach the authoring agent.** Unsupported `assert:` prose
  can now become grounded, read-only assertions during recording instead of
  failing at the grammar parser. Checkbox actions have a structured model tool,
  avoiding fragile rule-string generation. Replay still uses deterministic checks.

- **Visible browser runs no longer start with an unused extra tab.** Private
  browsers reuse Chrome's blank startup page for the flow. Loaded pages are
  preserved, and shared-browser flows keep their isolated contexts.

- **A stuck CDP connection now fails in seconds, not minutes.** `frame_act`
  and `probe_frame` waited on the vendored transport's own `idle_browser_timeout`
  (300s) for a single call's response - a value shared with two unrelated
  purposes elsewhere in that fork, so raising or lowering it isn't safe to do
  directly. Confirmed live: about a third of attempts on one spec spent 3-10
  minutes on a single stuck call instead of the usual ~35-50s for the whole
  flow. Both calls now bound their own wait to 30s from the caller's side
  (the same fix browser-use applied for the identical failure shape), so a
  dead connection is retried immediately instead of waited out.

- **The AI doctor tests no longer borrow the developer's saved credentials.**
  Clearing shell variables still let `config.yaml` supply a real key, turning a
  missing-key check into a paid model call. The tests now use an empty, temporary
  config home and restore the inherited environment when each check finishes.

- **Repair uses the model credentials already saved for recording.** A desktop
  recording could succeed while `heal` claimed no model was configured, because
  only recording loaded the saved config. Healing now loads those same settings,
  including the Anthropic workspace, while explicit environment values still win.

## 0.23.6

- **SAP redraws no longer fail readiness checks when a dialog disappears or a control temporarily loses its box.** Visibility is read atomically for CSS/text targets, and scoped pre-click checks wait for a renderable control without retrying the click.
- **SAP value-help inputs keep their entered value.** Popup search fields no longer receive the ordinary screen-field blur/commit sequence.
- **Framed typing uses the shared CDP transport recovery policy.**

- **A killed `flowproof` process no longer leaves its shared browser
  running.** `SharedBrowserGuard`'s cleanup is a `Drop`, which only runs on a
  normal unwind — a `SIGTERM` (a CI job's timeout, a stuck-process cleanup
  script, a plain `kill`) terminates the process before `Drop` ever fires,
  reopening the exact orphaned-Chrome leak #593/#594 closed, just through a
  different door. `run_cli` now installs a signal handler that force-kills
  the shared browser on `SIGINT`/`SIGTERM` for the ordinary CLI process;
  `capture` keeps handling its own interrupt (it never touches the shared
  browser) and now also stops cleanly on `SIGTERM`, not just Ctrl-C.

- **A CDP transport fault gets more than one chance to clear before a web
  step fails.** A single fixed ~300ms retry was not enough against a real
  Fiori system under load: a clean live re-verification still hit "underlying
  connection is closed" 3 of 6 runs, including a call that already had that
  one retry failing twice in a row. Every transport-faulting call
  (`with_element`, `frame_act`, `probe_frame`) now shares one retry policy —
  three retries with growing backoff (300ms, 600ms, 900ms) — instead of each
  giving up after its own single attempt.

## 0.23.5

- **AI authoring can double-click a grounded control directly.** Requests to
  activate a grid editor no longer reject the existing driver action or force
  the model to substitute two separate clicks.

## 0.23.4

- **Empty SAP item fields remain available to AI authoring.** Crowded toolbars
  no longer crowd the first custom grid row out of the scene. Column labels
  and row identity let the model distinguish Material, Quantity and Plant
  before values have been entered.

## 0.23.3

- **An organization-level Anthropic key works once it names its workspace.**
  Anthropic rejects such a key with a 400 unless the request carries an
  `anthropic-workspace-id` header, and the only advice was "make a different
  key". `flowproof config ai --workspace-id` (or `FLOWPROOF_AI_WORKSPACE_ID`)
  stores the id once and every model call sends it; a workspace-scoped key
  is unaffected.

- **A `--json` replay reports each step as it finishes.** The report is only
  complete at the end, so a long SAP replay used to be silent for a minute
  and then dump everything at once — fine for CI, useless for a person or a
  desktop app watching it. Every finished step now prints one line to
  stderr, in the shape of the verdict lines, while stdout stays the pure
  JSON report it always was.

- **Browser key presses accept Space and Spacebar.** Both names now produce
  the real space key event, so AI-authored keyboard activation reaches the app.

- **AI authoring can reveal a grid cell without treating a row collection as a
  scroll container.** Invalid collection scrolls are rejected for reauthoring,
  and grounded scroll-into-view actions use the existing replay primitive.
- **OpenAI authoring no longer rejects the default GPT-5 before it can act.**
  Requests use completion-token budgets and model-default sampling; custom
  OpenAI-compatible servers retain their existing request parameters.

## 0.23.0

- **Browser recordings preserve captured text exactly while matching visible
  labels consistently.** Soft hyphens no longer make recorded and replayed
  title assertions disagree, iframe label actions follow probe matching, and
  accessibility hints must identify the intended control before promotion.
  Redirects no longer leave the browser waiting on a completed request.

- **Fiori regression controls distinguish assertion failures from broken
  infrastructure.** A missing input, login failure, or unavailable target
  cannot count as proof that a negative assertion worked. Evaluation runs
  retain their own evidence without rewriting the source recordings.

- **Agent conversations check every delivery, including a single user
  message.** Command agents receive later messages only after all model
  activity settles; incomplete, empty, or timed-out delivery windows cannot
  produce a successful recording. Interactive recording checks flow-wide
  assertions and reaps its process when the terminal fails. Conversation
  modes that cannot preserve declared containment or observation are rejected
  before execution; interactive MCP interception is not yet supported.

- **A stopped business workflow can retain confirmed IDs without repeating
  its completed stages.** Opt-in suite checkpoints persist passing reports
  and exports, and resume checks the reviewed inputs before doing anything.
  A failed or interrupted stage stays uncertain and blocks automatic resume;
  a lost acknowledgement is never treated as proof that a write did not happen.
  `--stop-after` provides a deliberate pause at a confirmed boundary.

- **A business workflow can now select exactly which flows may run and
  prevent later operations from executing without their prerequisites.**
  `order` was only a sort: candidate files still ran, and a failed creation
  could be followed by a dependent posting. Opt-in `flows`, `depends_on`
  and `stop_on_failure` make selection and failure policy explicit, validate
  the graph before execution, and retain skipped stages in the suite report.

## 0.22.0

### Added

- **`record` now diagnoses a live-recording failure, asks the configured
  authoring model for a minimal `.flow.yaml` edit, applies it, and reruns in a
  bounded loop (default 3 attempts) instead of just reporting the first
  failure.** It stops early as an engine gap when the same failure category
  recurs on the same step with no progress, or when the model itself says the
  failure isn't fixable by a flow edit. The loop only ever writes the target
  `.flow.yaml` and its `trace/repair.json` sidecar report; `--no-repair`
  restores the original single-attempt behavior. Verified live against a real
  Fiori tenant: a deliberately malformed step failed `record`, the model
  correctly diagnosed and rewrote it, and the rerun passed with zero manual
  edits. See `plans/007-autonomous-flow-repair-loop.md`.

- **The repair loop recognizes a load-timing race as its own category,
  distinct from a wrong target.** Previously it had two moves — rewrite a
  step's text, or declare an engine gap — so a genuine timing race (the
  target was right, the page just hadn't settled yet) burned an attempt
  guessing new, wrong text instead of just waiting longer. A new
  `widen_timeout_seconds` patch only regex-replaces a step's `within Ns`
  window (capped at 120s), so a timing-race fix can't also change what the
  step is waiting for.

- **An `engine_gap` verdict gets one fresh retry before it's treated as
  final.** Live testing against a real Fiori tenant found the same symptom
  (a wait target briefly resolving to empty text) diagnosed as an unfixable
  engine gap once and a fixable timing race twice, across otherwise-identical
  runs — a verdict driven by one ambiguous read of a flaky moment was ending
  the whole record attempt immediately. `record` now starts the flow over
  completely fresh (new driver session, new login) once before reporting a
  hard failure; if that also fails, both failures are recorded together in
  `<flow>.repair.json` as agreeing evidence of a real problem, not a coin
  flip. A budget-exhausted verdict (repair genuinely tried real fixes and
  none stuck) doesn't get this free retry.

- **Every command now checks, at most once every 24h, whether a newer
  flowproof release exists, and prints a colored notice to stderr.** Nothing
  told a user they were on an outdated CLI short of checking manually. The
  check can never affect a command's outcome — any failure (offline, API
  down, malformed response) is swallowed silently, bounded by a 1.5s timeout
  — and never writes to stdout, so `--json` output and the mcp-stdio protocol
  stay clean. Since distribution is split across pip and npm with no
  reliable way for the binary to know which channel installed it, the
  message shows both upgrade commands plus a release-notes link rather than
  guessing. `FLOWPROOF_NO_UPDATE_CHECK` opts out entirely (CI, air-gapped
  machines); `NO_COLOR` and a non-terminal stderr both fall back to the
  plain, colorless form.

- **Traces carry a first-class `side_effect` record and lane, and `record`
  now populates it with observed filesystem writes.** Assertions about what
  an agent changed on disk previously had nothing to bind to in the trace
  format itself.

- **What an agent destroys is now evidence, and evidence you can assert
  on.** A run that deleted a customer file printed the fact to stderr and
  passed every check there was: the destruction lived in a channel nobody
  reviews, no diff records, and no assertion could reach. An observed run
  now records a `side_effects` lane - workspace-relative names only,
  everything doubtful hash-redacted, scanned by the secret store-guard
  before the trace is minted - and `assert_no_side_effect` turns it into a
  verdict with the egress honesty rules: where observation cannot run it
  fails "cannot certify" rather than passing vacuously, a blind supervisor
  cannot certify either, and a violating record mints no trace. Observation
  is still not containment: a run supervised only to watch reports its own
  tier and never claims `enforced` for a policy nobody declared.

### Changed

- **The package now calls itself alpha, not pre-alpha.** The PyPI classifier
  said `2 - Pre-Alpha` since the first publish, which reads as "nothing works
  yet" to anyone evaluating the package from the outside — and that reading
  has been wrong for a while: record and replay, model-grounded authoring,
  healing, suites, run recordings and the MCP server all ship and are tested
  in CI. Alpha is the honest word for "works, interfaces may still move".
  Classifier and the Python SDK README moved together.

## 0.21.0

### Added

- **`flowproof config sap`/`fiori` store SAP GUI and Fiori credentials in one
  per-machine file, seeded into the environment as a fallback.** Every SAP or
  Fiori flow needed `SAP_USER`/`SAP_PASSWORD`/... exported by hand in every
  shell that ran `record` or `run` — nothing wrong with a shell export, but
  nothing durable either. `flowproof config sap`/`fiori` write to a per-user
  config file (`0600` on Unix) instead, and `apply_suite_context` seeds any
  of its variables that aren't already set before `${VAR}` resolution runs —
  an explicit shell export, CI secret, or a suite's own `env:` still wins.
  `sap` and `fiori` are independent profiles, not one shared identity, since
  a real deployment's Fiori login (often SSO-fronted) can differ from its
  SAP GUI one. `flowproof config show`/`path` read it back, password masked.
  See `plans/001-credential-config.md`.

- **`flowproof config skill` installs an Agent Skill so a coding agent can
  walk a user through credential setup instead of them reading docs.**
  Writes `.claude/skills/flowproof-config/SKILL.md` and
  `.agents/skills/flowproof-config/SKILL.md` by default — `--claude`/
  `--agents` narrows to one, `--dir` adds another skills-root, `--force`
  overwrites a differing file. The skill never handles a password itself,
  only walks the human through the flag-driven `config sap`/`fiori` call.
  See `plans/003-agent-config-skill.md`.

- **`flowproof doctor --sap`/`--fiori` report what's actually reachable,
  before a flow is written or a credential is spent.** `--sap` is
  observation-only on Windows: SAP Logon attach state, an existing
  session's `Info.User` if any, login-screen presence — it never
  authenticates, since SAP already rejects a bad login on its own and a
  wrong one risks locking the account. `--fiori` goes further: an
  unauthenticated reachability GET first (status, elapsed time, the
  post-redirect URL — a redirect to an external SSO host is exactly the
  risk `sap`/`fiori` being separate profiles exists to catch), then, only
  when `FIORI_USER`/`FIORI_PASSWORD` are both configured, a real login
  attempt through the same rules-authoring path a flow would use. That
  second stage is real UI automation against a live system, so `--fiori` is
  deliberately not CI-safe — a human running it occasionally is fine, a
  scheduled job re-attempting a stale password every five minutes is the
  lockout scenario this explicitly does not want. See
  `plans/002-sap-fiori-doctor.md`.

- **`flowproof config ai` stores the model-authoring API key the same way,
  replacing a hand-exported `ANTHROPIC_API_KEY`/`OPENAI_API_KEY`.** One
  neutral `ai.api_key` is stored under a strict `anthropic`/`openai`
  provider choice; at runtime it seeds `FLOWPROOF_AI_API_KEY` first, then
  the provider-specific compatibility variable if that's still unset.
  `model` stays an advanced flag-only override, since a model swap can
  silently drop a capability (vision, tool use, structured output) that
  authoring needs — not a prompt an ordinary setup should offer.
  `--clear-api-key`/`--clear-model` remove just that field.
  `flowproof doctor --ai` validates the configured key with a tiny model
  call and prints no key material. See `plans/008-ai-authoring-config.md`.

- **A flow's own business data can live beside it, with no `suite.yaml`
  required.** `record`/`run` auto-load a sibling `<flow-stem>.values.yaml`,
  and `--vars <path>`/repeatable `--var KEY=VALUE` override or supply it
  directly — closing the last piece of "one `.flow.yaml` + one
  `flowproof config` + one `flowproof run`, no suite" (issue #534). Suite
  runs apply each flow's values as a scoped overlay, so one flow's values
  file can't leak into the next. `author-from-doc` can now also write a
  sibling values file when the source document marks business data with
  `VALUE: NAME=value`. See `plans/004-single-flow-shareability.md`.

### Fixed

- **A prefilled Fiori/SAP WebGUI field could accept a typed value and then
  silently revert to its old one.** Live verification of the values-file
  work above reached a real report screen where a business value looked
  typed but SAP restored the field's previous value once the page
  processed it — a value-setting step passing on keystrokes sent, not on
  the value actually landing. Same-origin framed native inputs that match
  the SAP WebGUI pattern now click, select-all, backspace, type, and Tab to
  commit, then read the field back before the step is allowed to pass;
  generic framed and top-level inputs are unaffected. See
  `plans/005-fiori-field-commit.md`.

- **A missing `SAP_*`/`FIORI_*` variable now names the fix, not just the
  gap.** `run`'s human step output pointed at an unresolved `${VAR}` but not
  at what to do about it; it now suggests `flowproof config sap` or
  `flowproof config fiori` by name when the missing variable is one of
  theirs. `--json` output is unchanged.

## 0.20.0

### Added

- **flowproof publishes a security reporting policy and a threat model.**
  Nothing told a researcher how to report a vulnerability privately, and
  nothing wrote down what flowproof's containment, credential handling, and
  secret handling actually guarantee versus what they don't — for a tool
  adopters use to decide whether an agent may touch a production system,
  that gap was itself a risk. `SECURITY.md` opens a private reporting route
  (GitHub private vulnerability reporting, now enabled on this repository)
  and `docs/threat-model.md` maps every claim to the code that enforces it —
  the model-proxy credential boundary, Linux seccomp and Windows WFP egress
  containment (and the true no-op on everything else, made safe only by
  `assert_no_egress`'s fail-closed gate), the narrower-than-it-sounds secret
  scan, and more. It also names seven gaps found while writing it — an
  unredacted debug bundle among them — rather than staying silent about
  them: honesty about what is and isn't enforced is the same principle
  `egress.rs` already lives by, applied to the document as much as the code.

- **A same-origin framed `Click` and `Press … button` now dispatch a real
  trusted click, not a refusal.** A classic SAP GUI for HTML screen embeds
  its whole UI in a same-origin iframe, and every tab strip, button, and
  field on it lived behind that frame boundary. Clicking one was refused
  outright: a pointer action inside a frame could only ever reach it as an
  untrusted synthetic event, which an application checking `isTrusted` is
  free to ignore while the step still reports success - a real
  release-without-effect false green, so the refusal was the honest answer
  at the time. It no longer has to be. The driver now computes the target's
  page-absolute point (the frame's own offset in the parent document, plus
  the element's offset inside the frame) and dispatches the same
  `Input.dispatchMouseEvent` sequence the top-level document's click
  already used - the click is real, `isTrusted` is true, and an application
  driven this way cannot tell the difference from a person. `Hover`,
  `Double-click`, `Right-click`, and `Upload` inside a frame stay refused;
  none has this point-computation wired up yet.

- **A framed `Type` into a real `<input>`/`<textarea>` now types for real.**
  Framed value-writes previously set `.value` through the native setter and
  fired synthetic `input`/`change` events - correct for anything listening
  to those events, and wrong for anything that is not. A live SAP GUI for
  HTML screen tracks its own field state off real keyboard events, the same
  way its desktop ancestor always did, and never saw a synthetic write at
  all: the field stayed visibly empty no matter what the trace said it
  typed. The driver now clicks the field for real, selects any existing
  value, and types the real keystrokes CDP would generate for an actual
  person - the same trusted path the top-level document's `Type` already
  used. Anything framed that is not a native input (a contenteditable, a
  custom widget) keeps the synthetic write, since there is no native
  keystroke target to land on.

- **A framed element is now found by the label its OWN form control
  resolves to, not by matching arbitrary text.** `the "Material" in the
  iframe "X"` used to search the frame for any element whose raw
  `textContent` read exactly `"Material"` - which, on a screen where the
  visible label and the input it labels are separate DOM nodes (common
  outside hand-rolled markup), matched the label itself, never the field.
  Typing then landed on a `<div>`, silently no-op'd through the
  now-corrected trusted-keystroke path, and the search it was meant to fill
  in ran empty. Both the write and read paths now check a form control's
  native `.labels` association first - the same relationship `scene()`
  already uses to report a field's label back to authoring - before falling
  back to the old plain-text search, so a label naming a real field finds
  that field.

- **`flowproof record` shows the browser by default; `--headed`/`--headless`
  make the choice a flag, not tribal knowledge.** Watching a `web` recording
  has been possible since `FLOWPROOF_HEADED` shipped, but only if you already
  knew the variable existed - nothing in `--help` said so, and a new user
  evaluating flowproof against a tool like Tosca (where you always watch the
  browser while recording) got a blank terminal by default. Recording is the
  one human-in-the-loop step, so it now opens Chromium unless told not to;
  `flowproof run` (replay) is unchanged and stays headless, because it is
  meant to run unattended on CI runners that often have no display at all,
  and a default flip there risks the false-green class of bug this project
  exists to catch - headed Chromium sizes its window from the desktop, so a
  visual baseline recorded one way and replayed the other reports a mismatch
  that has nothing to do with the flow. Anything that scripts `flowproof
  record` without a person watching (CI, a container, a cassette-generation
  pipeline) needs `--headless` now; everything else needs nothing at all.

- **The SAP test simulator models more than one screen shape.** Every
  automated SAP check ran against the same flat VA01 window - one `wnd[0]`,
  every field hanging straight off it. A fixture like that cannot fail.
  Window scoping could break, nesting could break, and nothing short of a
  person sitting at the one real SAP machine the team has would notice.

  The simulator now serves two more shapes. A classic `GuiTableControl`
  carries its cells as CHILDREN, under SAP's real `[column,row]` ids, so the
  tree walk has to recurse past depth two and `FindById` has to survive an id
  with brackets and a comma in it. Back opens a `wnd[1]` modal that sits in
  the session tree beside `wnd[0]` and leaves it again when dismissed - and
  the two windows deliberately share no text, so which window a reader is
  reading is a question with an answer.

  `sap_sim_e2e` drives both through the production COM engine.

### Fixed

- **The Python SDK's dev/test lock resolved a known-vulnerable `pytest` for
  Python 3.9.** `pytest < 9.0.3` has insecure `/tmp/pytest-of-{user}`
  handling on UNIX (GHSA-6w46-j5rx-g56g); the fix only ever shipped in the
  9.x line, and 9.x dropped Python 3.9 support outright, so a plain floor
  bump was unsatisfiable for the 3.9 branch of the lock. The `dev`
  dependency group now declares its own `requires-python = ">=3.10"`
  (`[tool.uv.dependency-groups]`), separate from the package's own
  `requires-python = ">=3.9"` — running the test suite from source now needs
  3.10+, same as CI already effectively runs, while nothing changes for
  anyone installing the shipped `flowproof` package on 3.9. The lock now
  resolves one `pytest` version everywhere: 9.1.1, patched.

- **The nightly SAP suite was failing on the same field, every night, for a
  reason nobody had looked for.** Every scheduled `sap-e2e` run since early
  August had failed on the first field of every flow that types into one —
  while the one flow that never touches a field kept passing. The heartbeat
  script written to keep an idle SAP session alive (#453) had nothing to do
  with it: it isn't invoked from the workflow at all, and even where it was
  separately registered on the runner, its scheduled task had no
  `-Principal`, so it silently stopped reaching the interactive desktop the
  moment that session's RDP connection went from active to disconnected.

  The actual failure was inside the job itself. `sap-session-bootstrap.ps1`
  logs the session in once, at job start; the login is genuinely fine at
  that point, confirmed by `cargo test sap_e2e` passing cleanly a few
  minutes later. But two full `cargo build`s follow with no shared
  incremental cache — around seven minutes of pure compilation, untouched
  by any SAP activity — and by the time the flow suite starts, the
  application server has logged the session out for sitting idle. The
  client raises its own "maximum user idle time exceeded" notice, a native
  Win32 dialog outside SAP's scripting object model — invisible to
  `FindById`, so nothing already in the driver could see or close it, and
  every field lookup after it just timed out waiting for a screen that was
  never going to render.

  `sap-session-bootstrap.ps1` now recognizes that dialog and dismisses it
  (declining, not accepting — the default button opens a second window
  that would need dismissing too), and `sap-e2e.yml` runs bootstrap a
  second time immediately before the flow suite, not only once at job
  start, closing the actual idle window instead of one that had already
  passed.

## 0.19.0

### Added

- **A refused value stays out of the trace.** A recorded correction used to
  memorialize its own fumble: type 1200, type 800 (appended into 1200800 by
  the pre-0.18 typing), clear, type 500 - four steps where one is the truth,
  and every replay re-performed the lot, driving the app through its error
  state on purpose, for ever.

  The repo already had the principle, applied everywhere except here. An
  occluded click is not recorded, because it records a success the page never
  saw. A walk-away from a rejected form is not recorded, because it records a
  success the page refused to give. But a VALUE the page rejected - same
  verdict, from the same page - was recorded, and then replayed.

  When the rejected-form guard fires and the correction sticks, the writes
  that produced the red fields are now dropped before the trace is minted and
  the survivors renumbered. The trace reads as the one line a person would
  have left: the value that stuck. The live run is unchanged; only the
  fumble's memorial goes.

  Three guards keep the drop honest. The recording spans join BEFORE the
  prune, so heal's before/after frames keep pointing at the moment they
  filmed. An observer between fumble and correction - a capture, an assert, a
  click - blocks the prune, because it read the page WITH the fumble in it
  and a trace without it would replay a different observation than the one
  recording verified. And positional selector paths are never pruned, since
  the same string can name different elements across a DOM mutation.
  Everything unprovable fails open to the journal.


## 0.18.0

### Changed

- **Targeted typing means fill, on every adapter.** Typing into a NAMED
  field now states what the field should read: whatever it held is replaced,
  the way every mainstream tool works. Appending was never a designed
  contract - it was an accident of the web keystroke path, and not even a
  uniform one, since framed typing, the select branch and SAP fields always
  replaced.

  What the accident cost was found the expensive way. A correction typed
  800 - the right value - into a payload field still holding the refused
  9000, and the page saw 9000800. The recording survived only because the
  model noticed the tool's own behaviour in the scene, cleared the field and
  retyped.

  Each adapter keeps the contract in its own idiom: web selects the content
  and sends the same trusted keystrokes (a keydown-filtering app still sees
  real keys), Windows UIA selects-all with its own chord and gains the
  `clear_text` the Replace grammar always erred on there, vision composes
  the chord its clear already used, SAP was already fill. Focused typing -
  `Type <text>` with no target - stays raw keystrokes and APPENDS: it is
  the step for dropdown filters, pre-focused rename boxes, and adding to
  what is there.

  A spec that relied on targeted typing appending would change meaning. No
  committed flow does, and the docs never promised it - but that is the
  reason this is 0.18.0 and not 0.17.1.


## 0.17.0

### Added

- **A refused value re-authors the rest of its step.** A person handed "fill
  out all the vehicle data" types a truck-plausible payload, watches the form
  go red, reads "must be a number between 1 and 1000", types a smaller number
  and carries on. flowproof could not, and a recording died on a form a person
  would have finished.

  Two things stopped it, and the spec was not one of them.

  The guard that catches a rejected form before the click that leaves keyed
  its one-correction-per-problem rule on the FIELD, so a second attempt read
  as a repeat of the first however different the value — one try, where a
  person gets as many as it takes. The value was in the scene and unused. It
  is in the key now: a different value earns another look, the same value
  twice still reads as a decision.

  And nothing weighed the rule at the moment of choosing. A value outside a
  plainly stated range is now CHALLENGED before a keystroke reaches the
  browser, which is cheaper than a rejected form and leaves the guard's
  correction for a problem it has not already been warned about.

  Challenged, not refused. The rule is scraped from copy written for a person:
  "between 3 and 20 characters" is the same six words as a value range, a
  wrapper can lend one field's message to its neighbour, and a step may MEAN
  to enter something the page refuses to see what it says. A model that
  repeats its value after being asked is taken at its word, and the
  application decides. Being wrong costs a question, never a recording.

  Recorded against an unchanged spec, the trace now reads 5000, then 800,
  then 500 — the sequence a person would have produced.


## 0.16.1

### Fixed

- **One rejected field was reported as three, two of them unfixable.** A
  validation framework sets its marker on the WRAPPER, not the control, so
  the check for it walks up from the element. Asked of every scene entry,
  that flagged the label and the error message inside the wrapper as well as
  the field: one bad value named three times, two of them things nothing can
  type into.

  A recording died on it. The page refused a payload, the guard caught it
  before the click that leaves the screen and re-authored the step quoting
  the rule back — and the correction it asked for listed `#payload` beside a
  `label.main` and a `span.error` carrying the same sentence. A model gets
  one correction before the same rejection is treated as a decision rather
  than a hiccup, and that one can be spent on a span.

  Only a control can be rejected, and only a control can be corrected, so
  only a control is asked. The rule the page states is read the same way: a
  label repeating a constraint is not a field that has one.


## 0.16.0

Recording could not finish a flow written the way a tester talks. This
release is the seven-defect chain that stopped it, found by recording one
insurance quote against a live application until it worked.

Every one of them was a fault in what the recorder could PERCEIVE, and
every one of them read, at first, as the authoring model being wrong. It
never was. The scene described a page that had moved on, or omitted a
control the page had drawn for itself, or reported a rejected form as a
clean one — and the model reasoned correctly from what it was handed.

The flow this was found on now records end to end and replays
deterministically, six consecutive runs, zero model calls.


### Changed

- **A version tag now publishes.** Both publish workflows were
  `workflow_dispatch` only, so pushing `v0.15.0` did nothing and the release
  still had to be triggered by hand — a step easy to forget after tagging, and
  easy to mistake for having released.

  They now also fire on a tag matching `v[0-9]+.[0-9]+.[0-9]+`. The pattern is
  exact rather than `v*` so an experimental tag cannot ship a release, and a
  new guard refuses a tag whose name disagrees with the version it would
  build. That guard is not hypothetical: a `v0.14.0` tag was created on the
  commit that bumps to 0.15.0. While nothing consumed tags it was merely wrong
  in the history; with tags publishing, the same slip would ship 0.15.0
  labelled 0.14.0, and registry versions are immutable.

### Fixed
- **The authoring scene could describe a page that no longer existed, and the
  model took the blame.** The inventory was read the instant the previous step
  finished. A step that navigates leaves the next step's scene racing the new
  page, and a server that renders every variant of a form and hides the
  irrelevant ones in script briefly presents *all* of them as rendered.

  On the Tricentis sample app this was reliable rather than rare. `Open the
  truck insurance quote` was authored correctly, and the scene captured
  immediately after was the union of two forms: a motorcycle `#model` —
  actionable, with its own options list — beside the truck's `#payload`. The
  model grounded faithfully onto `#model`, exactly as instructed, and the
  recorder then refused the step because no such element existed by the time
  it ran. The failure read as a model inventing a selector. It was the scene
  that lied; the model had copied a target it was entitled to copy.

  The web scene is now read only once two readings agree on which targets
  exist, with the document loaded. That narrows the window rather than
  closing it — a navigation that has not begun still presents a settled old
  page, and a single-page app never leaves `readyState complete` at all — but
  it removes the case this was losing recordings to.
  Agreement *before* load completes does not count, because that is precisely
  the window the pre-script union looks stable in. Only the set of targets has
  to hold still — a clock, a character counter, or a field mid-edit changes
  text on every reading without changing which elements exist, and waiting on
  those would wait forever. A page that never goes quiet is captured anyway
  after a bounded wait: recording a carousel is better than hanging on one.


- **Recording refused a click replay would have waited for.** The occlusion
  probe's own comment said it used "the same predicate as replay's
  actionability gate, so the two agree by construction". The predicate was the
  same. The waiting was not: replay polls the gate to the step's deadline,
  recording asked once and aborted. A toast on its way out, a modal backdrop
  mid-fade, a carousel between slides — each reports "something else would
  receive this click" the instant it is asked, and each is gone a moment
  later. Recording refused pages it could have recorded, and the trace it
  declined to write would have replayed.

  Recording now polls the same gate for the same budget, measured as wall
  clock exactly as replay measures it — a count of polls would omit the probe
  round-trips between them and let recording out-wait replay on a slow
  transport. Not a new constant:
  recording bakes `step_timeout_ms()` into every targeted step's existence
  precondition and replay waits exactly that recorded value, so both are
  derived from the one number and follow its `FLOWPROOF_STEP_TIMEOUT_MS`
  override together. The direction is the part that matters — recording must
  never accept a click replay would reject, so out-waiting replay is the one
  error that cannot be tolerated: it mints a trace whose first replay fails.

  An occluder that outlasts the budget is still refused, with the message it
  always had. This buys the transient cases only, which is all a wait can buy.

- **The two E2E jobs had been red on `main` for a day, and nothing on a pull
  request could see it.** `web E2E` and `windows build + E2E` are off the PR
  path, so they run only on push to main — every PR involved went green, and
  main went red on merge, repeatedly, for two unrelated reasons.

  `notepad_author_e2e` builds a `FlowSpec` literally and the struct had grown
  three fields it did not list (`apps`, `exports`, `login`). The file is
  `#![cfg(windows)]`, so no amount of `cargo clippy --all-targets` on Linux or
  macOS ever compiled it.

  `web_e2e` asserted the whole-run GIF renders, but GIF assembly became opt-in
  when `--video` landed and the test kept running with defaults — it expected
  an artifact nothing had been told to produce. It now asks for one, so the
  assertion tests what it claims to.

## 0.15.0

A maintenance release with one theme: the things that were true in writing but
not in the code.

A SAP flow's `login:` block, which 0.14.0 shipped, was documented alongside
examples the grammar refuses — `Remember the "…" matching /\d+/ as order`
appeared in two more places while the same document listed that exact form
under "Refused on purpose". The examples are fixed, and a test now reads the
prose pages so the next drift fails a test rather than a reader's first
recording. `documented_grammar_examples_all_resolve` was a hand-kept list of
strings; nothing had ever read the docs.

Two advisories left the tree: PyO3 to 0.29, and `cryptography` to 50.0.0 in the
Python SDK's lock file. Neither reached a user — the second is dev-only — but
the lock file is what every contributor and every CI run installs.

And a keystroke stopped costing 213 milliseconds.

### Changed

- **A keystroke cost 213 milliseconds, and almost none of it was work.** The
  CDP transport gives the socket reader thread and every sender one shared
  mutex, and the reader holds it across a blocking read — so a send did not
  race the reader, it waited out a read already in progress. Profiling a form
  flow found the reader holding that lock for 94% of the run's wall-clock,
  sends waiting a mean of 10.7ms each, and the writes themselves costing
  0.07ms. Typing is two calls per character, so a form paid for it by the
  letter: 38.8 seconds for a seven-step, 78-character flow.

  A second cost sat on top. Responses were awaited by polling a channel every
  5ms rather than blocking on it, and every tab-level call paid that poll
  twice — once for the `Target.sendMessageToTarget` ack, once for the real
  response. The ack wait was 5.25ms while the response it was waiting behind
  had already arrived, at 0.03ms.

  The workspace now pins a patched `headless_chrome`: the reader's read
  timeout drops from 100ms to 1ms, and responses block on the channel instead
  of polling it. The same flow runs in about 5 seconds, typing at roughly
  20ms per character and a click at 0.2s. A git patch is viable because
  nothing here goes to crates.io — the wheel and the npm package are built
  from this workspace.

  This is a mitigation and the code says so. Reads and writes still share one
  lock, so a send still queues behind a read; the constant only bounds how
  long. The fix is to split the transport's halves, which belongs upstream.

### Fixed

- **The fix for "a step naming a whole form authored one field" could make it
  author none.** That fix let one step answer with a sequence, and grounded the
  sequence as a unit: if any single action failed, all of them were refused, so
  a half-filled form could never reach the trace. That part was right and
  stands. What was wrong was the correction. A refused sequence went back to
  the model as the original question with the failure appended and a closing
  instruction to reply with "ONLY the corrected JSON object" — singular. A
  model that complies returns one action. So a step meaning a whole form was
  answered with a sequence, refused over one bad target, and then re-answered
  with a single field: fewer fields than the one-action-per-step behaviour the
  sequence was introduced to replace, and on a form long enough, none at all.

  The odds were the mechanism. Each action grounds or does not roughly
  independently, so a one-action step landed at some rate and a twelve-action
  step landed at that rate to the twelfth — and the one retry had to win the
  same throw again, from scratch, having been told to come back with less. The
  longer the form, the likelier the step authored nothing, which is why this
  showed up on forms rather than on clicks.

  The retry is now a correction rather than a fresh question: it names which
  action was refused and why, states how many actions before it had already
  grounded and asks for those back unchanged, and asks for an array. Nothing
  about what is *accepted* moved — a sequence still lands whole or not at all.

- **A high-severity advisory sat in the Python SDK's lock file.**
  `cryptography` was pinned at 49.0.0, which GHSA-g6cj-pr64-35w5 names
  (fixed in 50.0.0). It arrives transitively — `mcp` pulls `pyjwt[crypto]`
  pulls `cryptography` — and `mcp` is in the `dev` dependency-group, so it
  never reached the published wheel and no user was exposed. A locked
  vulnerable version is still a locked vulnerable version: it is what every
  contributor and every CI run installs, and "not shipped" is a reason to fix
  it calmly rather than a reason to leave it. Now 50.0.0; ruff and the 25
  pytest tests pass unchanged.

- **The docs still demonstrated a step the grammar refuses, in two more
  places.** An earlier pass fixed the `exports:` walkthrough and one
  multi-surface example; it missed the same
  `Remember the "…" matching /\d+/ as order` in authoring.md's Phase 2 block
  and in multi-surface.md's agent-seam block, because the fix was by hand and
  by hand is how the first two got there. A reader following either one got a
  refusal from the tool that had just taught them the step.

  Both now read the number from the field that holds it. More to the point,
  a test reads the prose pages now: every step in every fenced yaml block of
  authoring.md, multi-surface.md and getting-started.md is checked against
  the set of shapes the grammar recognises in order to reject. It asserts
  only that — not that each step resolves — because a plain step is
  natural-language intent for the model author by design, and demanding it
  parse deterministically would fail on examples that are perfectly correct.
  The extraction also fails if it stops finding steps, so it cannot quietly
  degrade into a test that passes by reading nothing.

- **The published wheel carried two known PyO3 advisories.** `flowproof-python`
  was pinned to PyO3 0.26, which RUSTSEC-2026-0176 (out-of-bounds read in
  `nth` / `nth_back` for `PyList` and `PyTuple` iterators) and RUSTSEC-2026-0177
  (missing `Sync` bound on `PyCFunction::new_closure` closures) both name, and
  both are fixed only in 0.29. This is the one dependency in the workspace that
  ships to users rather than staying in a build: the extension module is the
  wheel.

  Now on 0.29, which required no source change - the binding was already written
  against the `Bound` API the advisories left alone. `cargo audit` reports no
  vulnerabilities. The `abi3-py39` floor is unchanged, so the wheel still
  targets Python 3.9 and older interpreters keep working.

  Two unmaintained-crate warnings remain, `paste` (RUSTSEC-2024-0436) and
  `ttf-parser` (RUSTSEC-2026-0192). Both arrive through `imageproc`, a
  dev-dependency of `flowproof-cli`, so neither is in a shipped artifact and
  neither is a vulnerability.

## 0.14.0

This release is about the test case that does not fit in one flow. Real work
crosses seams — SAP GUI creates the order, the web portal must show it — and
until now the only bridge between two flows was a hand-written script, exactly
the glue flowproof exists to replace. A flow can now declare `exports:`, handing
named values from its own captures to the flows after it, resolved at replay
time from replay-time captures.

The seam *inside* one flow closed in the same release. `apps:` declares named
surfaces, steps live in `in:` blocks, and a flow written that way records,
replays and heals: one flow file, one trace, every step routed to the surface
that ran it, and replay from the trace alone with zero LLM calls, exactly as a
single-surface replay. Each surface carries its own config — `browser:` for a
web surface, `window:` for a desktop one, vision included — and a screenshot
baseline names its surface, so a `gui` baseline can never be compared against a
`portal` frame. Single-surface traces serialize byte-for-byte as before.

SAP flows also stopped borrowing their identity from the environment. A flow
names the user it logs in as, so the clerk-then-approver case is two flows with
one `login:` block each rather than two process-global variables that cannot
both be set at once — and the password stays in the spec, with no field in the
trace to leak it.

A step also stopped being one action. "Fill out all the vehicle data" authored
a single field and moved on, because the authoring protocol accepted only one
JSON object — so the form failed its own validation with a trace that looked
authored. A step is now a unit of intent: the model may answer with a sequence,
grounded as a whole, and the scene it reasons over finally reports what a
control holds rather than only what it is.

And runs got faster where the time actually was. Every web probe walked an
element-handle path costing four to six CDP calls, which is why turning video
off never helped: a click is ~1.3s now against ~3.9s, a short type ~2.5s
against ~5.6s, headed and headless alike.

### Added

- **A SAP flow can name the user it logs in as.** Credentials came from
  `SAP_USER`/`SAP_PASSWORD`, which are process-global — so a test case that
  acts as a clerk and then as an approver could not express its second user
  at all, and a run needed environment set up outside the spec before it
  would work. A flow now takes a `login:` block (`user`, `password`,
  optional `client` and `language`), and a suite of flows with one block
  each is the two-user test case. Values may be `${VAR}` references
  resolved at every launch, or literals, so a flow can run with nothing
  configured anywhere. The password never enters the trace: it has no
  header field, is read from the spec at each launch, and the header
  carries only `login_user`, because a recording that cannot say which
  identity produced it is not reviewable. `login:` without `connection:`
  is refused — it reads like it picks an identity, but with nothing to open
  it could only attach to whatever session was already there. And a session
  logged in as somebody else is no longer taken over: flowproof opens its
  own connection and logs in beside them, since driving the wrong identity
  passes while proving nothing. Flows with no `login:` block behave exactly
  as before. An `apps:` surface entry parses and validates the same block —
  it is the shape a same-system two-user case wants — but nothing stages a
  surface's credentials yet, so `record` and `heal` refuse such a flow by
  name at launch rather than driving whatever session was already open as
  whoever opened it. Until that lands, the same case is a suite of
  single-surface flows chained with `exports:`, one `login:` each.

- **`flowproof heal` works on multi-surface flows — Phase 2's list is
  empty.** Healing was refused on the belief it needed multi-surface
  replay; it never did. Heal is re-record-plus-diff, and multi-surface
  recording already ships — so heal now runs on the same surface
  registry, proposes a trace that keeps the multi header and per-step
  surface attribution, and flags a step that MOVED between surfaces as a
  `surface` change, because the same action against another app is not
  the same step. An unchanged flow still proposes nothing.

- **`assert_screenshot` works in multi-surface flows: a baseline's
  identity names its surface.** It was refused because the identity did
  not — two blocks reusing one name would have overwritten each other's
  baseline, and a `gui` baseline could quietly stand in for a `portal`
  frame. The recorder now qualifies each baseline once, at authoring:
  stored and compared as `<name>@<surface>.png`, carried in the trace, so
  minting and replay follow with no changes of their own. Two surfaces
  may reuse one spec name; `@` in a spec-chosen name is refused, naming
  the reservation, so no user name can collide with another surface's
  baseline.

- **A desktop surface carries its own `window:` — and vision becomes a
  surface.** A Citrix/RDP-published app could not join a multi-surface
  flow: vision attaches to a window by title, and there was nowhere
  per-surface to say which. `window: {title: …}` on a vision surface is
  that attach selector (required, stored raw in the surface entry so a
  `${VAR}` resolves at every replay), and `width`/`height` (optionally
  `x`/`y`) pin any desktop surface's shape at its FIRST activation — what
  was APPLIED is recorded per surface, position included even when the
  spec never asked for one, and replay reproduces it exactly. On a web
  surface `window:` is a parse error naming `browser: viewport`; a
  lopsided geometry (width without height) is refused like the
  single-surface rule before it.

- **A web surface of a multi-surface flow carries its own `browser:`.**
  A Fiori portal surface could not pin its viewport: `browser:` was
  flow-level config, refused on multi-surface flows, so a flow recorded
  on one window shape could replay on another — the exact drift the
  single-surface header field exists to prevent. The block now sits on
  the surface entry (same shape, one level deeper), travels on the
  surface's header entry, and both factories stage it through one shared
  helper in the only window staging can land: between the driver's
  construction and the launch its first activation performs. Record and
  every replay launch that surface the same shape; on a non-web surface
  the key is a parse error naming whose config it is.

- **A multi-surface trace REPLAYS — Phase 2 closes.** Each step recorded
  which surface ran it, and replay now dispatches on exactly that: a
  surface change is an activation (lazy launch on the first visit,
  re-foreground after), performed by a registry rebuilt from the header's
  own surface map — so a replay needs the trace and nothing else, makes
  zero LLM calls, and resolves `${VAR}` urls and connections fresh from
  this run's environment. A capture minted on one surface is re-read LIVE
  and typed into another, which the round-trip test proves by replaying
  against a different order number than record saw. On a plain
  single-surface driver the first attributed step refuses by name — a
  multi trace can never quietly replay against one app. `run` and suites
  lost their refusal, and `heal` lost its own a slice later (above). The
  test case that started all this — SAP GUI
  creates the order, the portal must show it, SAP confirms — is now one
  flow file, one trace, free on every CI run.

- **A multi-surface flow RECORDS.** The recorder meets an `in:` block by
  activating its surface on the registry — lazy launch on the first
  visit, re-foreground after — and every recorded step carries the
  surface that ran it, authored against that surface's own grammar (what
  a SAP adapter performs differs from what a browser does). Captures
  cross blocks with no new machinery: the namespace was always
  flow-scoped, only the surfaces changed underneath it — an order number
  remembered on SAP GUI types into the portal as `${captured.order}`,
  and the trace stores the NAME, never the value, exactly as before. The
  header is the `multi` sentinel plus the surface map with config stored
  as written, so a `${VAR}` connection resolves fresh at every replay.
  Replay was the next slice and landed in this same release (above);
  `assert_no_secret_leak` on a multi-surface flow is still refused until
  its corpus is defined rather than scanned vacuously.

- **The driver layer can now hold several surfaces and drive exactly one.**
  A `SurfaceRegistry` stands where a single driver otherwise would,
  routing every call to the ACTIVE surface of a multi-surface flow:
  launch is lazy, a launched surface is kept alive (a return visit
  resumes the same browser, the same SAP login), and everything fails
  closed by name — a call before any activation, an undeclared surface,
  and the new `activate_surface` trait hook, whose DEFAULT refuses on
  every ordinary driver so a mis-wired run says it is single-surface
  instead of silently driving the wrong app. The recorder starts using
  this in the next slice.

- **The trace format can now say which surface a step ran on.** A
  multi-surface trace (docs/multi-surface.md) carries its named surfaces
  in an additive header `apps` map and attributes each step to one via an
  optional `surface` field — both absent on single-surface traces, which
  serialize byte-for-byte as before (a conformance test now holds that
  line). The header's `app` then carries the reserved name `multi` with
  adapter `multi`, deliberately not a copy of any one surface: an engine
  predating multi-surface fails loudly at load instead of replaying every
  step against whichever surface happened to be first.

  Writing the fixture surfaced two places the schema disagreed with the
  engine it describes: the `app` object refused `command` and `geometry`
  (so every `windows`-flow header failed validation), and the adapter
  enum was missing `api` (so an out-of-band flow's header did too). Both
  had been wrong for as long as no fixture carried one — the same lesson
  as the action-enum gap before it, and the reason the new fixture
  exercises a `command`+`geometry` surface explicitly.

- **The multi-surface vocabulary, one slice ahead of its engine.** A flow
  can now declare `apps:` — named surfaces (`gui: {app: sap}`, `portal:
  {app: web, url: …}`) — with its steps in `in: <surface>` blocks, exactly
  one surface active at a time. The vocabulary parses and validates for
  real: every wrong combination is a parse error naming the right spelling
  — a block naming an undeclared surface lists the declared ones, a bare
  step at top level says where steps live, `agent` and `api` surfaces are
  refused each with its reason, `url:`/`connection:` sit on the surface of
  their kind, and flow-level surface config says where it moved. The
  engine followed within this release, slice by slice (the entries above),
  and until each slice landed `record` and `run` refused by name and
  pointed at the shipped alternative — a suite of single-surface flows
  chained with `exports:` — rather than driving the wrong surface. The
  vocabulary first meant specs could be written and reviewed while the
  engine was built, and every refusal was the documentation of its own gap
  (docs/multi-surface.md has the plan).

- **A test case that crossed technologies had no way to carry a value
  across the seam.** A flow drives exactly one surface — that is by design,
  one driver per flow — but the real-world test case is "SAP GUI creates
  the order, the web portal must show it", and the order number exists
  nowhere except on SAP's status bar at run time. Captures are flow-scoped
  and suite `env` is fixed before any flow runs, so the only bridge was a
  hand-written script between two flowproof invocations: exactly the
  harness glue flowproof exists to replace.

  A flow can now declare `exports:` — `ENV_NAME: template`, where the
  template resolves `${captured.<name>}` from the flow's own captures once
  its last step has passed. The pairs become environment variables for the
  suite's remaining flows, which reference them as ordinary `${VAR}`s: the
  downstream trace stores only the reference, and the handoff happens at
  replay time from replay-time captures, so flow B replays against the
  value flow A's replay just read. Nothing is persisted — the trace holds
  the capture name, the report and the `[EXPORT]` line hold the export
  name, and the value lives only in the memory of the run. An export whose
  capture was never remembered fails the flow that owns the captures,
  naming what was in scope, rather than a downstream flow failing over a
  variable nobody visibly set — and a failed flow exports nothing.

### Changed

- **A web step spent most of its time asking the page questions the slow
  way.** Every probe — exists, enabled, stable, would a click reach it —
  walked an element-handle path costing four to six CDP calls, and the
  transport pays up to ~100ms per call (its sender serializes behind the
  reader's blocking socket read). A click cost ~3.9s and a short type ~5.6s
  with recording OFF — which is why turning video and keyframes off never
  made runs faster: the time was not in the artifacts. The probes now ask
  the page once: existence is one `evaluate` for css and text-anchor
  targets, and the whole actionability gate is one round trip through the
  new `AppDriver::actionability_gate`, whose default composes the three
  probes so every other driver behaves as before. Cell, scoped, and framed
  targets stay on the element-handle path, where their resolution semantics
  live. Same questions, same order, same answers: a click is ~1.3s, the
  type ~2.5s, headed and headless alike. What remains is the transport's
  per-call latency — visible in typing, two calls per character — which is
  headless_chrome's to fix. `docs/authoring.md` is re-measured to match.

- **The docs on automators.ai were a release behind, and nothing said so.**
  The workflow that republishes them skipped when its deploy-hook secret was
  missing and exited 0, so every run since the workflow was added reported
  success while publishing nothing. The secret had never been set. The visible
  result was a getting-started page still promising an automatic
  `recording.gif` after `--video` had made it opt-in — documentation that
  contradicted the tool, with a green tick next to it.

  A missing secret now fails the job with the two commands needed to fix it,
  and a rejected hook fails it too rather than printing an error body and
  exiting 0. `workflow_dispatch` was added so a human can republish without
  an empty docs commit. The deploy that does not happen no longer looks like
  the deploy that did.

- **The recording page answered a question nobody was asking.** `/docs/recording`
  opened as a design specification — status line, numbered sections, scope
  notes — so someone arriving to find out how to turn the video off met §1's
  principles instead. The controls were on the page, buried in §3 between the
  `FrameSource` abstraction and the artifact bundle layout. A reader who gave
  up before finding them concluded the flags did not exist.

  The page now opens with what a reader came for: a table of the three
  recording controls with their defaults, the CLI and SDK forms, and how to
  review what was captured. The design record follows under *Design notes*,
  unchanged in substance and still numbered, because it is worth keeping — it
  just is not the first thing a person needs.

  Three pieces of prose had also outlived their subject. The trace schema
  section was still labelled `PROPOSAL` though `recording` and `redaction`
  ship in `trace-v1.schema.json` today; the redaction layer was still
  described as something "this PR creates"; and the healing diff view was
  listed as out of scope in the same document whose §8 describes it as built.

### Fixed

- **Two documented examples showed grammar the engine refuses.** The
  `exports:` walkthrough and the multi-surface example both captured an
  order number with `Remember the "…" matching /\d+/ as order` — a regex
  form the rules grammar declines by name, so a reader following either page
  got a refusal from the tool that had just taught them the step. Both now
  read the number from the field that holds it, which is what the refusal
  tells you to do. The examples are strings in
  `documented_grammar_examples_all_resolve` now, so the next drift fails
  a test instead of a user's first recording.

- **The report attached ten screenshots when eight were captured.** Step
  time ranges are contiguous — one step ends on the millisecond the next
  begins — and the report viewer bracketed frames inclusively on both ends,
  so a frame captured on the shared boundary rendered under BOTH steps. A
  reviewer counting evidence saw captures that never happened. Each frame
  now renders under exactly one step, the earliest whose range brackets it,
  with a test that puts frames on the boundary and counts what the HTML
  shows.

- **"Fill out all the vehicle data" authored one field and moved on.** A plain
  step could only ever become ONE action, because that is what the authoring
  protocol accepted: one JSON object, one target, one verb. So a step naming a
  whole form filled its first control, the next step pressed Next, and the form
  failed its own validation — with a trace that looked authored. The tool
  answered a different question from the one asked, and said nothing about the
  difference. A person driving the same page does not stop after one field;
  neither should the step that says "all".

  A step is now a unit of intent. The model may answer with a SEQUENCE of
  actions, and the contract asks it to carry out the whole step rather than a
  first instalment. It is still one model call per step, still grounded to the
  same listed inventory — the sequence is rejected as a whole if any one action
  in it is not grounded, so a half-filled form cannot reach the trace — and the
  recorder performs and verifies each action exactly as before. The trace lists
  every action individually, so replay is no less deterministic than a flow
  spelled out field by field. A bound of sixty actions per step distinguishes a
  large form from a model that has started looping.

  The scene was the other half of it. It described what a control *was* and
  never what it *held*, and a `<select>` was represented by its text content
  truncated at eighty characters — on the Tricentis sample form, that is
  "– please select –, Audi", with the remaining fifteen makes invisible. A
  model asked to fill that dropdown could only guess, and a `<select>` refuses
  a name it does not have. Entries now carry `value`, `checked`, `required`,
  and, for a dropdown, its exact `options`. A password's value is never
  reported: the scene travels to a model.

- **Three flags shipped without ever being written down.** `run --trace`,
  `heal --trace` and `doctor --prompt` existed, worked, and appeared in
  `--help`, but no page a user reads mentioned them. That is a quiet way to
  not ship a feature: an adopter who cannot find a flag does not have it. The
  trace-path overrides now sit in `docs/getting-started.md` next to the
  convention they override — including the part that bites, that a suite run
  resolves traces by name and ignores `--trace`, so a relocated trace reads as
  a flow that was never recorded. `--prompt` is documented in
  `docs/agent-testing.md` for the case that motivates it: an agent that routes
  on the task can answer `Say hello.` without calling a model at all, and
  report a zero that says nothing about the wiring.

  A test now holds the line. `documented_flags.rs` walks the clap definition
  and fails when a visible flag or subcommand appears in no `docs/*.md` and
  not in `README.md` — mechanically, the way the trace schema is checked
  against its docs, because "remember to write the prose" has now failed
  several times. It only asks that a flag be *mentioned*; a bad explanation is
  still a human's job to catch.

## 0.13.0

This release is about what a run leaves behind, and what a person is allowed to
watch. Visual evidence used to be a fixed tax: every run captured a frame around
every step and assembled a GIF, whether or not anyone would ever open it. It is
now a choice made per run — screenshots by default because the report is built
from them, animation on request, and a sparse or silent mode for suites that
only need a verdict. That choice belongs to every caller, not just the shell:
the SDK and the MCP tools take the same controls with the same defaults, so an
agent no longer has to shell out to the CLI to make it. When a person does want
to look, `--keep-open` holds one visible browser at the final page instead of
forcing a rerun to see what happened.

SAP flows also start. A named SAP flow can now launch SAP Logon, pick the right
connection out of several, and treat a transaction SAP refused as the failure it
is rather than a step that passed.

### Added

- **The recording controls stopped at the command line.** `--recording-detail`,
  `--video` and `--highlight-cursor` reached only shell callers, so the SDK and
  the MCP tools — the surfaces agents actually drive — were stuck at full
  density with no way to ask for a GIF. An agent replaying a suite paid for
  screenshots it had no use for, and an agent that wanted an animation to hand
  a reviewer had to shell out to the CLI to get one.

  `record()` and `run()` now take `recording_detail`, `video` and
  `highlight_cursor` — on `Flow`, on the module-level functions, and on the
  `flowproof_record` / `flowproof_run` MCP tools. The defaults match the CLI's,
  so existing callers see no change, and an unknown density is rejected before
  the engine drives anything rather than after.

- **A visible browser can stay open for inspection without changing the safe
  default.** `flowproof record <spec> --keep-open` and single-flow
  `flowproof run <spec> --keep-open` imply headed Chromium, wait after the flow
  completes, and exit when its window is closed. The steered window is
  maximized and brought to the foreground before navigation begins. Ordinary
  runs still close their browser automatically. Suites, retries, and JSON mode
  reject the flag rather than turning unattended automation into a hidden wait.

### Changed

- **Every run paid for a GIF almost nobody opened.** Visual capture had one
  setting: a frame before and after every single step, assembled into
  `recording.gif` at the end. That is evidence a reviewer wants when a flow
  drifts, and dead weight on the hundred green suite runs between those
  moments — paid on the path that is supposed to be the cheap, repeatable one.

  Capture density and animation are now separate, execution-time choices on
  both `record` and `run`. Screenshot checkpoints remain the default, because
  the report's step viewer is built from them; GIF assembly is opt-in with
  `--video`. `--recording-detail low` keeps the initial state, every fifth
  completed step, and the final state; `--recording-detail off` stops capture
  entirely. `--highlight-cursor` draws a visible cursor and a bright click halo
  into the frames, rendered after redaction so it cannot expose masked pixels.
  All of it changes artifacts only: the same actions, assertions, redaction,
  and verdict execute either way.

### Fixed

- **A SAP flow could neither start SAP Logon nor reliably select its requested
  connection.** `connection:` was passed to `OpenConnection`, but only after a
  `SAPGUI` COM object already existed, so a closed SAP Logon could never reach
  that call. When SAP was open, the adapter inspected only the first connection
  and could attach to the wrong system or wait forever behind an unrelated
  half-open connection.

  A named SAP flow now starts `saplogon.exe` when needed, discovers default
  installs or `SAP_LOGON_EXE`, selects an existing matching connection or opens
  the requested one, scans all candidate sessions, and completes the standard
  login from `SAP_USER`/`SAP_PASSWORD` (plus optional client/language). Startup
  gets a practical 60-second default, and failures distinguish missing paired
  credentials, non-standard login screens, post-login dialogs, and disabled
  scripting without exposing secrets.

- **SAP could reject a transaction while Flowproof treated the navigation as
  successful.** The COM call itself succeeds when SAP reports an application
  error only in `wnd[0]/sbar`. Flowproof now promotes SAP status types `E` and
  `A` to failures with the original status text, accepts a plain transaction
  code such as `VA01` and records the deterministic `/nVA01` OK code, and uses
  portable transaction `SMEN` rather than the internal `SESSION_MANAGER` name
  in its Easy Access smoke flow.

- **Sonnet 5 could spend Flowproof's entire 1,024-token authoring allowance on
  reasoning and never reach its answer.** Anthropic returned a valid signed
  thinking block with `stop_reason: max_tokens`; Flowproof called that an
  unexpected response shape and printed the enormous opaque signature into
  the terminal. Anthropic authoring now has an 8,192-token ceiling, leaving
  room for reasoning and the small structured answer, while the
  OpenAI-compatible path keeps its existing 1,024-token bound. If a model
  still reaches the ceiling before emitting text, the error now names token
  exhaustion and the configured budget instead of misdiagnosing the response.

## 0.12.2

Flowproof now completes the natural-language authoring path for the browser
actions used throughout the obstacle-course material. Authors describe what a
person does—drag a task, click part of a control, count rows, choose several
options, work inside a frame—and the recording model grounds that intent to the
live page. The resulting trace remains deterministic and replay makes no model
calls.

Headed Chrome runs also have a clean lifecycle: one maximized private window is
owned and closed by each flow, with no oddly sized keep-alive window or empty
tabs left behind.

### Fixed

- **Watching a web flow left a blank Chrome window behind.** The shared-browser
  optimization kept a blank tab alive in Chrome's default window, then opened
  the actual flow in an isolated-context window. In headed mode the useful
  window closed with the flow and exposed the oddly-sized keep-alive window,
  sometimes with two empty tabs; repeated executions made the leftovers look
  like a leak.

  Headed runs now own one private browser process, maximize its visible window,
  and close it with the flow. Headless suites still reuse one warm browser.

- **Natural-language capture could not read an unlabelled value in a
  div-based row.** Web scene extraction only listed readable leaves with a
  globally unique id, attribute, or class. A value such as the generated order
  id in Tricentis obstacle 64161 was visible and stable relative to its `order
  id` label, but absent from the model's allowed target inventory; a model that
  correctly inferred a scoped selector was then rejected for inventing it.

  The web scene now exposes such values as grounded scoped targets: a stable
  container selector, neighbouring text anchor, and non-positional inner
  selector. Model authoring copies the opaque target token, while the trace
  persists the ordinary deterministic scoped selector and reads the value
  fresh on every replay.

- **Several ordinary human instructions still required rules syntax.** The
  authoring model could only emit a small set of direct actions, and its live
  scene omitted useful off-screen controls, table collections, same-origin
  frame contents, drag targets, and small visual targets. Instructions such as
  “drag task 1 into todo”, “click the right half”, “remember the number of
  rows”, “select these four options”, or “enter Tosca in the embedded form”
  could therefore fail even though the intended control was visible to a
  person.

  Model authoring now grounds drag, point click, count capture, single and
  multi-select, exact scrolling, frame-scoped input, and key presses directly
  from natural language. The expanded page inventory includes rendered
  off-screen elements and stable collection/frame targets; the model still
  cannot invent selectors, and replay still uses only the persisted
  deterministic trace.

## 0.12.1

Flowproof's default authoring path now treats a human sentence as intent, not
as a partly structured command. An author can write “type other into the name
field” without knowing that the application calls the element `name01`:
Flowproof gives the model the live scene, lets it ground the request to that
element, and records the resolved action deterministically. Replay still makes
no model calls.

Authors who need exact control can opt into the existing rules syntax with a
`rules:` prefix or `--author rules`. The same `auto`, `llm`, and `rules` modes
now behave consistently in the CLI, suite recording, Python SDK, MCP server,
and healing flows.

### Fixed

- **Natural-language steps could silently take the deterministic rules path.**
  Small wording changes could therefore reinterpret ordinary prose as an ID or
  selector and fail to find an element. Plain steps are now model-grounded by
  default, while rules parsing is explicit and visible.

- **The model did not have a usable view of the application to ground intent.**
  Authoring now distinguishes readable scene context from actionable targets,
  resolves labels and human descriptions to live element identities, and
  returns structured ambiguity when more than one target remains plausible.

- **Authoring mode differed between entry points.** CLI authoring, missing-suite
  recording, Python, MCP, and healing now share the same routing contract and
  report whether a step used the model, explicit rules, a fallback, or a reused
  resolution.

- **Some model expansions could produce unsafe or unverifiable actions.**
  Targetless typing and drags without an assertion are rejected, multi-action
  expansions are validated, and every accepted result is compiled into an
  ordinary deterministic trace before replay.

## 0.12.0

An application that must be asked twice, a page that faults on the way to the
goal, a list that has to be put in order — none of these could be written
down, because the grammar had no way to say "keep going until" or "only if".
`repeat:` and `when:` say it, and they expand while RECORDING: what lands in
the trace is the passes that actually ran, as ordinary steps. A recording
stays a recording, and replay still decides nothing.

`Drag` arrives on the terms it was twice refused on. It was deferred for
landing 4 drops in 8, and a mechanism that flaky is worse than none — it
teaches the reader to re-run instead of investigate. Two structural defects
were costing it, and neither was the pacing these notes twice blamed: the two
midpoints were read in different layouts, so scrolling the target into view
moved the source out from under the press, and the intermediate moves named
no held button, which a mouse-family library reads as the button having come
up. It lands 20 in 20 now, and it ships with the rule that a drop nothing
asserts is a drop nobody proved.

Underneath both is a click that reported a success it never had. Replay has
always refused to click an element another element would receive the click
for; recording did not check at all. So the click went to the occluder, the
page did nothing, and the step was written into the trace as though it had
worked — a recording that cannot replay, made by the tool whose job is to
notice exactly that. The two now run the same predicate. This makes recording
stricter, which is the point: a flow that clicked a covered element and
appeared to work was never working, it was recording.

### Fixed

- **A click that landed on an occluder was recorded as a success.** Replay
  refuses to click an element another element would receive the click for.
  Recording did not check at all, and that asymmetry is the worst way round:
  the click went to the occluder, the page did not react, and the step was
  written into the trace as though it had worked. The result is a recording
  that cannot replay - produced by the tool whose entire job is to notice
  that.

  Found on a page whose second control sits at the overflow edge of a
  fixed-height container: at some window sizes it is genuinely covered.
  `Press` reported success sixty times while the page did nothing, and the
  same element under `Hover` - which has always run the hit test - said
  plainly that it was obscured.

  Recording now runs replay's own predicate before dispatching, so the two
  agree by construction. This makes recording stricter: a flow that clicked
  a technically-covered element and appeared to work will now fail where it
  used to pass. That is the point. It was never working; it was recording.

- **A test that refused to pass vacuously failed instead, and it was
  red-lighting every non-Linux machine.**
  `a_run_that_was_not_contained_keeps_no_evidence_from_an_optimistic_probe`
  asserts that a control record carries what the RUN achieved rather than
  what the host probe optimistically reported. To stop that passing for the
  wrong reason, it required the probe and the run to disagree - by asserting
  the probe says `Enforced`.

  That is only true on Linux. Everywhere else the assertion fired and the
  test failed outright, so `cargo test --workspace` was red before anyone
  had touched anything. The instinct was right and the mechanism was wrong:
  a test that cannot be meaningful on this host should say so, not fail.

  The disagreement is what the test needs, not which side of it the machine
  is on. Off Linux the probe still says "not contained" - but for a
  DIFFERENT reason - so comparing the two rendered lines keeps the test
  honest everywhere and green everywhere it is honest.

  A gate that is red by default is one people learn to read past, which is
  the whole reason it matters that this one was.

### Added

- **`Drag [the [2nd ]]"<source>" onto [the [2nd ]]"<target>"`.** The driver
  could drag; now a flow can say so. Both ends resolve through the ordinary
  selector ladder — the drop target rides in the trace as its own ladder, not
  as a bare string, because it has to survive the same drift the source does
  — and both wait to be actionable before the press.

  **The next step must be an assertion, or the spec does not compile.** Every
  other action has something intrinsic to verify: a click's element was hit, a
  scroll's offset took, a checkbox is checked. A drop has nothing. Its effect
  is app-defined and may be a reorder, a mutation that re-renders identically,
  or nothing whatsoever, and "the events were dispatched" is not a
  verification. Left alone, a drag would record green whether or not anything
  moved. Requiring the author to say what the drop did turns a silent no-op
  red at the assert.

  A drag inside a `repeat:` or `when:` needs its assertion inside the block,
  where the drop happened — an assertion after the whole loop could not say
  which pass moved anything.

- **A drag the driver can perform, measured rather than asserted once.**
  `AppDriver::drag` presses at a source, moves across with the button held,
  and releases on a target - the MOUSE family, which is what jQuery UI,
  SortableJS and react-dnd's mouse backend listen to. Not yet reachable from
  a flow; the grammar is the next step.

  It is here because the number finally justifies it. The same drag landed 4
  drops in 8 before, which is worse than none - a flaky mechanism teaches the
  reader to re-run instead of investigate. It now lands 20 in 20 against a
  live jQuery UI sortable, and the two defects that were costing it were both
  structural: the source and target midpoints were read in different layouts,
  so scrolling the second into view moved the first out from under the press;
  and the intermediate moves named no held button, which a mouse-family
  library reads as the button having come up.

  The measurement is a test rather than a note, because "it worked when I ran
  it" is not a claim this repository accepts about a mechanism.

- **A condition could compare a reading to a literal, but not to another
  reading.** Anything that sorts, ranks or pairs values branches on the
  ORDER of two things on the page, and there was no way to write that.
  `when: the "<a>" is greater than the "<b>"` (and `is less than`) reads
  both sides and compares them **numerically**.

  Numerically, and not as text, because `"9"` beats `"10"` as a string and
  loses as a number. Both readings look plausible in a diff and only one is
  what anybody means by "greater", so a side that does not parse as a number
  fails the recording and is quoted back rather than silently compared the
  other way.

- **Some applications will not settle without being asked twice, and the
  grammar had no way to ask.** Repetition and branching were refused on the
  grounds that a trace must be a recording of what happened, not a program
  that decides what to do. That reasoning holds. What it did not follow from
  is that the loop had to be refused - only that it must not survive into
  the trace.

  `repeat:` (with `until:` and a required `max:`) and `when:` are blocks,
  expanded while RECORDING. The condition is read against the live app, and
  what lands in the trace is the passes that actually ran: concrete steps,
  no loop and no branch. Replay reads a flat list and still decides nothing.
  `foreach` already made this bargain at parse time, which it can only do
  because its list is known before anything runs.

  If the condition never holds, recording fails and names the bound rather
  than pressing forever. The refusals stay, and now name the block that does
  the job - a refusal whose alternative is real is the one worth keeping.

- **A contained run could delete your files and the report would not mention
  it.** `assert_no_egress` can say an agent did not *send* the thing it must
  not; nothing said anything about *delete*. A run that unlinked the customer
  and renamed an export over the top of it finished green and silent —
  flowproof was watching one boundary and there were two.

  The seccomp supervisor that enforces egress now also traps the destructive
  filesystem syscalls — `unlink`, `unlinkat` (including `AT_REMOVEDIR`),
  `rmdir`, `rename`/`renameat`/`renameat2`, `truncate`, `ftruncate`, `creat`,
  `openat2`, and the open family when the flags carry `O_TRUNC` — and any flow
  already engaging containment prints what it destroyed:

  ```
  filesystem observation: observed (linux seccomp); 2 destructive syscall(s)
    unlinkat /home/u/exports/2025.csv at 412ms
    openat [O_WRONLY|O_CREAT|O_TRUNC] /home/u/db.sqlite at 899ms
  ```

  It **observes**. No new step, no new spec key, nothing new to assert on —
  the honest edge of the mechanism, not a first instalment. Every trap replies
  `SECCOMP_USER_NOTIF_FLAG_CONTINUE`, so the kernel runs the syscall and
  re-reads child memory *after* the supervisor decided, which a sibling thread
  can race. Fatal for a verdict, acceptable for a report: the trap fires on
  syscall NUMBER, so a path can be stale but a destructive syscall cannot hide.

  The open family is gated in-kernel on the `O_TRUNC` bit, so an ordinary read
  or append never wakes the supervisor and a contained run keeps its speed.
  Said out loud rather than left to be discovered: an `open` for writing
  *without* `O_TRUNC` followed by a write at offset 0 corrupts a file and fires
  nothing.

- **An action inside an iframe was refused, and the reason had stopped being
  the whole truth.** v1 refused every framed action on the grounds that
  actions act at composited coordinates resolved against the main document,
  so one could "succeed" without touching the frame. That is right — about
  COORDINATES.

  A same-origin frame does not need them. The parent's own scripts can
  reach `iframe.contentDocument`, so a value action is driven through the
  frame's DOM, the same mechanism `Select` already uses in the main
  document, and nothing is dispatched at a point.

  ```yaml
  - Scroll the "css:body" in the iframe "container" to 147px
  - Type Ada into the "css:#coupon" in the iframe "container"
  ```

  `Type`, `Replace`, `Clear`, `Check`/`Uncheck`, `Remember` and `Scroll`
  work inside a frame now. **Pointer actions stay refused** — `Click`,
  `Press … button`, `Hover`, `Double-click`, `Right-click`, `Upload` — and
  the error says why: a framed pointer action could only arrive as an
  untrusted event, which an application may ignore while the step still
  passes. That is release-without-effect, the shape `docs/design.md`
  already refuses for drag.

  **A framed `Type` is not the main-document `Type`, and the docs now say
  so.** In the main document it is real keystrokes; in a frame it is a value
  assignment plus `input`/`change`, so an app filtering on `keydown` will
  not see it. Two guards keep that honest rather than silent: the target
  must not be `disabled` or read-only — a value assignment succeeds on a
  disabled control where real typing would be ignored, so it is refused by
  name — and the value is read back from the element afterwards, so a
  control that rejected it fails the step.

  Resolve, guard, act and verify happen in ONE round trip, because a frame
  can navigate between calls and a write into a detached document succeeds
  and reads back correctly while touching nothing.

- **A container could only be scrolled to its edges.** `Scroll … to the
  top|bottom` had two positions, and an application that keys behaviour to
  an exact `scrollTop` had no step at all.

  `Scroll "<target>" to 147px` scrolls to an exact offset. Pixels, not a
  percentage, and this is the one place pixels are right: `scrollTop` is a
  real DOM unit applications assert on, while a percentage of `scrollHeight`
  is a unit nothing reads. (The click offset takes percentages for the
  opposite reason.)

  The unit is required — `to 147` is a parse error, so a second unit could
  never change what an old flow meant — and the offset is verified after the
  write with a ±1 tolerance, because `scrollTop` reads back fractionally
  under a non-integer device pixel ratio. A container that stops short
  FAILS rather than clamping silently, and a target whose content fits is
  refused, since scrolling it would pass without moving anything.

- **A control that acts on WHERE it was hit could only be hit in the
  middle.** `Click` goes to the element's midpoint, which is the right
  default and the only thing there was. A split button, a slider track, a
  canvas region - anything reading `offsetX`/`offsetY` - had exactly one
  reachable point, and for a control whose two halves do different things
  that point is arbitrary.

  ```yaml
  - Click "Click into my right half" at 75%,50%
  ```

  **Percentages of the element's own box, never pixels.** An element's size
  depends on the viewport and the font, so a pixel offset recorded on one
  machine addresses a different part of the control on another - the same
  reason the ordinal exists instead of coordinates.

  Out of range is a parse error, not a clamp: a clamped `120%` becomes an
  edge click that looks deliberate and is not what the author wrote.

  And the point is verified before the click dispatches, with the hit test
  `Hover` already uses. An offset can leave the element entirely - a
  rounded corner, an overlapping sibling - and a click that lands on the
  occluder while reporting success is the false green this repository keeps
  finding. It fails instead, naming the offset.

- **A dropdown inside a table row had no spelling at all.** Every other
  action learned the scope suffix - `Click`, `Type`, `Clear`, `Check`,
  `Press … button`, `Right-click`, `Remember` - and `Select` was simply
  never wired to it.

  That is the one control where it hurts most. A page that puts a `<select>`
  in each row gives them all the same label, so the only way to reach the
  third one was `the 3rd "Value"`: counting, which is exactly the
  positional addressing the scoped targets exist to remove. Change the row
  order and the flow selects in the wrong row, quietly.

  ```yaml
  - Select Approved from the "Value" column of the row containing "Invoice 4711"
  - Select "A", "B" from the "Tags" field in the item containing "Invoice 4711"
  ```

  It is the shared suffix parse, so everything it already understood comes
  along: the cell and container forms, the multi-option list, and
  conjunctive anchors. The role noun becomes optional once a scope has
  named the control - `"Value" column of the row containing "X"` is already
  unambiguous - but an unscoped quoted label still requires `field` or
  `dropdown`, so nothing that used to be a parse error quietly becomes a
  page-wide guess.

- **A page that rolls a dice could not be tested, only watched.**
  `browser.clock` has always pinned what a page reads as "now", on the
  argument that a flow whose meaning changes daily is not a test. The other
  half of that argument was never built: a page that mints a value from
  `Math.random` shows something different on every single run.

  For a value the flow only has to *compare*, a second read gets you by. For
  one it has to **enter** — a generated order id typed into the next field,
  a sum of two drawn numbers — there is nothing to read and no literal to
  write. The flow could not be authored at all.

  ```yaml
  browser:
    random:
      seed: 1234
  ```

  A seeded PRNG replaces `Math.random`, injected before any page script for
  the same reason the clock's shim is: a page that has already drawn cannot
  be un-randomised afterwards. Pinned, the value is a constant you can write
  by hand, and record and every replay see the same one.

  `seed` is a literal, never a `${VAR}` — a seed resolved from the
  environment would make one trace mean different things on different
  machines, which is the drift pinning exists to remove. Web-only, refused
  by name elsewhere rather than silently doing nothing, because there is no
  `Math.random` to pin on a desktop window or an OCR frame.

  Deliberately narrow, and stated rather than left to be discovered:
  `crypto.getRandomValues` is untouched (a security primitive, not a
  convenience), workers keep their own real `Math.random`, and server-side
  randomness remains `mock:`'s job.

  The test is the CONTRAST, because a pinned run agreeing with itself proves
  nothing if the page was going to agree anyway: unpinned, three loads draw
  three different values; pinned, three loads draw one; and a *different*
  seed draws something else again — without that last check, a shim that
  returned a constant would pass.

  **What it pins is the sequence, not the position**, and that distinction
  is worth stating before somebody meets it. The page draws the same series
  every run; which member of it reaches the value you care about depends on
  how many draws the page made first. A page whose earlier scripts draw a
  variable number of times can still hand you a different value — the same
  series, one place along. Seen once against a page that generates on
  focus: stable across six runs, shifted by exactly one draw on a seventh.
  So a flow that types a constant derived from a draw should assert the
  draw first, and the docs now say so.

- **A row that needs two columns to name it could not be named.** The row
  target identifies by content instead of position, which is the whole
  reason it exists — but it took one anchor, and one column is often not
  unique. A table with two people called John and two called Doe has no
  single anchor that finds John Doe's row. `containing "Doe"` failed with
  `matches 2 rows`, correctly and unhelpfully, and the only thing left to
  write was `tr:nth-child(2)`: the positional selector this target was built
  to remove, reintroduced by hand.

  ```yaml
  - Click the "Edit" in the item containing "John" and "Doe"
  - assert: the "Email" column of the row containing "John" and "Doe" shows john@example.com
  ```

  Every anchor must be in the SAME row, so the conjunction narrows rather
  than widens. Anchors that sit in different rows match nothing rather than
  picking one of them, and a conjunction that is still ambiguous gives the
  same `matches N rows` error a single anchor does — the diagnostic is not
  weakened by having more ways to be specific.

  The quotes delimit and `and` is a separator, the same rule the multi-option
  `Select` above uses, for the same reason: an anchor is arbitrary page text.

  This is not the selector growth the charter declines. That clause is about
  adopting another framework's idioms; this is flowproof's own
  identity-not-position principle reaching a table where one column does not
  identify anything.

- **Selecting four options selected one, and said nothing.** `Select` commits
  through the control's value setter, which is correct and is also a
  *replacement*. So the obvious spelling — four `Select` steps at one
  `<select multiple>` — left the last option standing, fired four `change`
  events at an app expecting one, and reported success.

  Nothing was available to write instead. The grammar had one option per
  step, and a multi-selection is not a sequence of selections; it is one
  state the control ends up in.

  ```yaml
  - Select "Functional testing", "GUI testing" and "End2End testing" from the "Methods" field
  ```

  Set-a-state, like `Check`: what is named becomes selected, what is not
  named does not, and the step means the same thing however the environment
  arrived. One `input`+`change` for the final state, because what the app's
  handler expects to see is a user finishing a selection rather than three
  of them.

  **Every item is quoted**, and that is the design rather than decoration.
  Option text is arbitrary application text: `"Rock, Paper and Scissors"` is
  one option on somebody's page, and a list split on commas and the word
  "and" would read it as three — silently, by selecting the wrong set. Only
  the quotes delimit.

  Names are resolved before anything is selected, so a typo in the third
  option leaves the control untouched rather than half-applied, and the step
  then reads the selection back to verify it took. Found while writing that
  check: a JS exception inside the driver does **not** reach Rust as an
  error, so the first version of this reported success on an option that
  does not exist. The outcome is now a value that comes back and is
  inspected, not an exception nobody catches.

- **A count could be asserted but never used.** `the "css:.row" appears 5
  times` has always worked, and it is the right step when you know the
  answer. When the app decides the answer — a table built from whatever the
  backend returned — there was nothing to write. The number existed, the
  grammar could compare it to a literal, and no literal was available.

  `Remember how many "<target>" appear as <name>` reads it into the same
  flow-scoped name a text capture uses, so everything captures already do
  keeps working:

  ```yaml
  - Remember how many "css:.order-row" appear as rows
  - Type ${captured.rows} into the "Rowcount" field
  - assert: the "Total" shows ${captured.rows} + 1
  ```

  Counting rides the ordinal every adapter already implements, so it means
  on each adapter exactly what `the 2nd "Row"` means there — no adapter
  changed to gain it. The number is read at execution time on record and on
  every replay, so only the reference enters the trace and a page that grew
  a row does not need it rewritten.

  **Zero fails.** A selector typo matches nothing, and so does an empty
  table — and `0` is a confident, plausible number to type into an
  application. A capture that answered `0` to both would be the silent
  wrong-value class again, so the step refuses and names the one that means
  zero: `assert: the "<target>" appears 0 times`.

  There is no second definition of what a number is: the computed
  comparison's normalisation is reused as it stands, which is what lets
  `shows ${captured.rows} + 1` compose without either side knowing about
  the other.

### Fixed

- **The containment tier was reported by a guess taken before the run.**
  A flow that engages egress prints a tier line, stores one in the trace,
  and keeps one in the run record. Only the trace was reading the tier the
  run *achieved*; the printed line, the `--json` payload and the run record
  all called the pre-run probe and reported that instead.

  On Linux the two cannot disagree — the seccomp filter installs in the
  child's `pre_exec`, so reaching a finished run means it installed. The
  probe was therefore not wrong, it was *load-bearing for a reason that
  had quietly stopped being true*: containment on other platforms has
  steps that fail after a probe says yes.

  Two artifacts describing one run differently is worse than either being
  wrong on its own, because an auditor has no way to tell which is lying.
  And in the run record it cost evidence rather than a label: the same
  field decides whether the blocked lane is evidence at all, so a
  mismatched tier either presents destinations this run never blocked or
  discards the ones it did.

  There is now one definition, `achieved_tier`, used by the certifying
  path and the reporting path alike — those computing it separately is how
  they came to disagree. The corrected line prints only when the run's
  answer differs from the prediction, so nothing about Linux output
  changes.

- **`Select` typed the option name when the option did not exist.** A JS
  exception inside the driver does not reach Rust as an `Err`, so the throw
  on a missing option looked exactly like "this element is not a
  `<select>`" — the one case the code below it exists to handle — and it
  fell through to typing the option's name into the dropdown.

  Typing into a `<select>` is itself a prefix search, so the step landed on
  whatever option starts with the same letters and reported success. Not a
  failure and not the option that was asked for: a plausible wrong answer,
  chosen quietly.

  The two cases are now different answers rather than the same one. A status
  value comes back and is inspected: `not_select` keeps the fall-through to
  typing, which is what it was always for, and a name matching nothing fails
  naming it. Prefix matching is untouched — it is the documented ladder
  (value, then exact visible text, then prefix), and `Audit` selecting
  `Auditor` is correct.

  Found while building the multi-option form, whose first version had the
  same defect and was caught by its own red-path test.

- **The docs never said what a typed capture does with the text around
  it.** `authoring.md` showed one form, `Type ${captured.oid} into the …`,
  and said the value is read fresh on every replay. It did not say that
  several references resolve in one step, that literal text between them is
  typed as written — or, the part that matters, that none of it is
  evaluated.

  So `Type ${captured.a} + ${captured.b} into the "Sum" field` types
  `12 + 30`. That is interpolation working exactly as designed. It is also
  close enough to an answer that a flow can go green on it while asserting
  nothing anybody meant, and the page that reads like the complete account
  of captures did not mention it.

  Documented now, with the non-arithmetic stated outright and the reason:
  a capture is text the app displayed, and handing it back is data entry;
  deriving a new value from two of them is a computation, and a trace
  carrying a computation has stopped being a recording. The one exception
  stays where it was — `shows ${captured.x} + <number>` on the assertion
  side, which answers "did this change by the right amount?", a question no
  literal can express.

  Pinned by a test that asserts `12 + 30`, so if arithmetic is ever added it
  has to arrive as a spelling that cannot be mistaken for this one.

- **A step the grammar had decided not to have was built by the model
  instead.** `record` resolves with rules first and hands anything they
  cannot parse to the LLM author. That is right for a step nobody has taught
  it yet. It is exactly wrong for a shape somebody deliberately decided
  should not exist: a loop, a conditional, a regex capture, a date
  expression. Those do not parse either, so they went to the model, and the
  model does what it is asked — it grounds the step onto something.

  `Click "Next" until the "Status" shows Done` became a single click. It
  recorded green. Then it failed roughly one replay in five, because the
  page needed between three and nine clicks, and nothing anywhere said the
  word "until" had been ignored.

  Every one of these declines already existed — in the charter, in
  `docs/design.md`, in this repository's own comments. What did not exist
  was anything that made one hold. A decline written only in prose is a
  decline the engine does not implement.

  So refusal is now a state the parser can be in, distinct from failure.
  `RulesError::Refused` means *recognised and declined*, it names what to
  write instead, and — the half that matters — it never reaches the model
  author. `Unresolvable` still falls back, because a step the rules do not
  understand is a question and the model is a reasonable answer to a
  question. A refused step is not a question.

  The test that pins it asserts `calls == 0` against a counting model
  client, in `Auto` mode: the mode that *would* fall back. A refusal proven
  only by its error message would be a refusal the fallback could still walk
  around.

- **The suite was red off Linux, for a wording.** `cargo test --workspace`
  failed on macOS and Windows on `a_control_record_states_the_containment_tier_it_ran_under`,
  which asserted the tier string contained the literal `Linux-only`. When
  Windows containment started, the message became "enforced on Linux
  (seccomp) and in progress on Windows" — more accurate, and no longer
  carrying that phrase.

  Linux CI stayed green, so nothing caught it: the assertion is inside the
  `else` branch that only non-Linux hosts take. What it cost was every
  local verification off Linux, where the required `cargo test --workspace`
  is red before you have touched anything — and a gate that is red by
  default teaches people to read past it.

  The test now asserts the substance, that the reason names where
  containment IS enforced, rather than one wording of it.

- **The published schema rejected traces flowproof itself writes.** The
  action `type` enum in `trace-v1.schema.json` listed thirteen of the fifteen
  actions the engine emits. `capture` and `set_checked` were missing, so any
  trace containing a `Remember …` or a `Check …` step failed validation
  against the schema this repository publishes as the contract.

  Nothing caught it, and the reason is the interesting part: the conformance
  test validates one fixture, and that fixture contained neither action. The
  schema was wrong for exactly as long as nothing exercised it — a gap that
  fails *green*, and on the artifact external consumers validate against
  rather than on anything our own code reads.

  Both are in the enum now, with their param shapes, and the fixture carries
  one of each — including the counted `capture` reading — so the enum cannot
  drift from the emitted actions again without a red test. Verified the
  other way too: with the old enum restored, the extended fixture fails.

- **Our own suite had a flaky test, and it was red-lighting `main`.**
  `seeded_fixture_mutation_survives_navigation` wrote two pages to disk and
  navigated between `file://` urls, asserting that a cart mutation survived
  the navigation. Chrome does not reliably share localStorage between two
  file documents — it partitions them — so the mutation could vanish for a
  reason with nothing to do with seeding, and the run failed with
  `cart: MISSING` after three green steps.

  It is off the pull-request path, running only on `main` and nightly, so it
  failed after merge rather than before it — three times across the day,
  interleaved with passes, on commits that had nothing in common.

  The fix was already in the file. `serve_site` serves several pages from one
  loopback port, which is one origin, and its doc comment says in as many
  words that `file://` is not a usable substrate for storage tests. This test
  predates its adoption and never moved over. Now it does.

  A flaky test in a testing tool is worse than elsewhere: the product's whole
  claim is that a green run means something.

- **A column was addressed by counting `th`s against `td`s.** The column
  index came from the table's header elements; the cell came from the data
  row's `td`s. A grid whose header row opens with a stub above the row-label
  column (`<tr><td></td><th>Monday</th>…`, every schedule ever built) shifts
  every data cell one place right of its header, so `the "Thursday" column of
  the row containing "11:00 - 13:00"` read Wednesday.

  It returned a real cell with real text, so the assertion passed — against
  the wrong day. Silently answering about the neighbouring column is the
  failure this target exists to remove; a header rename is loud, and this was
  not. Both sides now count header and data cells together and index the
  header within its own row.

- **`is visible` passed on a `display:none` element.** The second of two
  assertions that could not fail, found alongside the column bug above and
  sharing its shape: it answered a narrower question than the one the author
  asked, and the narrower answer was always yes.

  Presence was the whole check, and a hidden element is still in the DOM and
  still answers every selector — so the assertion could not fail on the one
  condition anybody writes it for. It reported an input visible while
  `Scroll … into view` refused the same element as unreachable, which is the
  contradiction that gave it away.

  Rendered-ness is now the browser's own answer (`display:none` anywhere up
  the tree, `visibility:hidden`, `content-visibility`, `hidden`), and
  `is not visible` is satisfied by absent OR hidden, because the user cannot
  see either. A failure distinguishes *present and not rendered* from *never
  appeared* — different bugs in the app under test, and the old message sent
  the reader after a selector that was already correct. Surfaces with no
  notion of rendered-ness beyond resolution (UIA, SAP, vision) keep the
  presence reading rather than inventing a second opinion.

## 0.11.0

Three things the driver could already do, and the surface would not let you
ask for: press a function key, type a value the application invented, and
watch the browser while you record. Each obstacle was one layer thick —
`virtual_key` has always mapped `F<n>` to `0x6F + n`, the field-entry path
never cared where its text came from, and Chromium takes a headed flag. The
grammar was the whole of what was missing, which is why the shipped SAP
adapter could not express F8.

The fix is that story inside out. A capture in a `Type` step was neither
refused nor resolved — it was entered as the eleven literal characters of its
own reference. A surface that does neither is worse than one that refuses,
because the refusal is loud and the flow that types the wrong value goes
green.

### Fixed

- **A capture in a `Type` step entered the reference as literal text.** The
  check that was supposed to refuse captures in actions sat below the branches
  that parse first, so `Type ${captured.oid} into the "Order id" field`
  recorded happily — and typed the eleven characters `${captured.oid}` into
  the field. `${VAR}` resolution leaves it alone because a secret name may not
  contain a dot, and nothing else looked. The docs said it was a parse error;
  it was neither an error nor correct.

  `Go to ${captured.oid}` slipped past the same way, for the same reason.

  Entering the wrong value silently is the worst outcome available to a
  testing tool: the flow goes green having done something nobody asked for.

### Added

- **A remembered value can now be typed.** `Remember the "id:oid" as oid`
  then `Type ${captured.oid} into the "Order id" field`. The capture resolves
  at execution time on record and on every replay, so — exactly like a
  `${VAR}` secret — only the reference ever enters the trace.

  This is the only way a value the application generates per run can be
  entered at all. There is no literal for a trace to record, so a recording
  of one would be wrong the moment it replayed. Proven with a fixture that
  mints a random id per run: three replays, three different ids, green each
  time, and the trace holds `"text":"${captured.oid}"` and no number.

  **Typing is where it stops.** A capture still may not choose an element or a
  destination — `Click "${captured.x}"`, `Go to ${captured.x}`, or one inside
  a target label are parse errors naming the reason. Supplying text the app
  just displayed is data entry, which is what a user does with a generated id;
  picking the next element is control flow decided by the system under test.
  A name that was never remembered fails closed, listing what was in scope.

- **Function keys could not be expressed at all, on any app.** `Press F8`,
  `Press Alt+F4`, `Press Ctrl+F2` — none of them parsed. The key list held
  `Enter`, `Escape`, `Tab`, the arrows and a handful more, and a key outside
  it was accepted only as a single character with a modifier, which is why
  `Control+V` worked and `Alt+F4` could not.

  That list gates every app, and SAP is largely *driven* by function keys —
  F3 back, F4 value help, F8 execute — frequently the only way to reach an
  action with no clickable equivalent. A shipped adapter could not express
  its most common interaction.

  The keystroke half was never missing: `virtual_key` has always mapped
  `F<n>` to `0x6F + n`, in the table every SendInput-based driver shares.
  Only the grammar refused to author it, so this reaches through to the
  driver that could already do the work.

  Found the hard way. A flow ending in "close the app" recorded fine — the
  authored step grounded onto Calculator's real title-bar control — and then
  failed every replay with `element did not appear within 5000ms`, because
  Windows renders that title bar through XAML and its caption buttons are not
  dependably in the UIA tree. All three rungs of that step's selector ladder
  described the same control, so the ladder that normally absorbs drift had
  nothing to fall back to. `Alt+F4` never touches the tree at all, and was
  the one thing that would have worked.

  **Web refuses them at authoring time rather than at replay.** The browser
  has no key definition for `F1`–`F12`, so a step that recorded happily would
  die a run later, far from the spec line that caused it. The error names the
  platform and points at `Press the "<label>" button`.

- **You can watch a web recording now.** `app: web` ran headless with no way
  to turn it off — the flag was a literal `true` in `launch_browser`, and the
  one thing that looked like an escape hatch, `browser: { args: [...] }` in the
  spec, could not help: Chrome has no flag that undoes `--headless`, and by the
  time a spec's args are appended it is already in the argv.

  That is the wrong default for exactly one step. Replay should be headless —
  it runs in CI, unattended, often with no display. But **recording is the
  human-in-the-loop step**, the one where you are watching to see whether the
  thing you described is the thing that happens, and doing it blind means a
  misread selector looks identical to a page that never loaded.

  `FLOWPROOF_HEADED=1` shows the window. An environment variable rather than a
  spec field, because watching is a property of the run you are supervising and
  not of the flow: a committed `headed: true` would follow the flow into CI,
  where nobody is watching. Presence-based like `FLOWPROOF_NO_SHARED_BROWSER`,
  so `FLOWPROOF_HEADED=0` still shows the window — a variable you bothered to
  set is one you meant.

  One caveat, documented beside the feature: headed Chromium sizes its window
  from the desktop and headless uses a fixed default, so a flow with visual
  assertions should pin `browser.viewport` or its baselines get recorded at one
  size and replayed at another.

## 0.10.1

Two defects that 0.10.0 shipped with, both found in the field on a
colleague's machine within an hour of each other.

### Fixed

- **LLM authoring could not work at all on the default model, and said
  nothing useful about why.** flowproof sent `temperature: 0` on every
  Anthropic request. The API has deprecated `temperature` on its current
  models, so the default — `claude-sonnet-5` — rejected every call with a
  400, as did Opus 5. Following `docs/getting-started.md` exactly, with a
  valid key and a funded account, produced `model call failed (anthropic):
  http status: 400` and nowhere to go.

  Nowhere to go is the real defect. The response body said `` `temperature`
  is deprecated for this model `` — one sentence, naming the field, and it
  was thrown away because only the status reached the error. Found in the
  field, on a colleague's machine, after the setup path had been assumed
  working; the diagnosis needed a hand-built `curl` reproducing flowproof's
  own request, which is not something a user should have to construct.

  Three things now hold. `temperature` is gone from the Anthropic request —
  authoring never needed it, since the model must copy a target token from
  the live scene verbatim and the result is recorded for review. A non-2xx
  quotes the provider's own explanation, with the API key redacted from it,
  because that text is what people paste into bug reports. And the answer is
  read from the first **text** block rather than the first block: a reasoning
  model emits `thinking` ahead of its answer, which would have been the next
  wall, reported as an unexpected response shape.

  `temperature: 0` stays on the OpenAI-compatible path, where it is accepted
  and free.

### Changed

- **The run wrote a visual report and never said so.** Every replay produces
  `report.html` — the step table, the per-step frames, the recording as one
  animation — and the verdict line pointed at `result.json` instead. On macOS
  and Linux the only adapter that drives a UI is `web`, and it is headless, so
  a first run shows no window and ends by naming a JSON file. The reasonable
  conclusion is that nothing visual was captured.

  It was, in a directory Finder hides by default. Found by watching someone
  reach a green first run on a Mac and ask how they were supposed to know it
  had done anything — the failure mode the charter ranks above the current
  milestone, arriving one step later than expected: not "cannot get to a first
  green run", but cannot tell that they did.

  The verdict line now names `report.html`. `result.json` is unchanged, still
  written to the same bundle, and still what `--json` reports as `report_path`
  — the machine surface stays the machine surface. **This changes stdout**: a
  script scraping the path off the human line now gets the HTML rendering.
  Read `--json` instead, which is what it is for.

## 0.10.0

### Fixed

- **A tool call the agent really made could be missing from the evidence.**
  0.8.0 fixed the MCP stand-in losing its whole recording when an agent killed
  it, by persisting the lane after every captured call. It was not enough. The
  stand-in forwarded the server's response to the agent BEFORE persisting it,
  and the moment the agent has a response it may kill the stand-in — so the
  final call of a session was lost while `record` still exited 0.

  Found by the falsifiability suite, with the real server's own request log as
  the oracle: the server was asked for `tools/call get_weather`, the lane held
  only `initialize` and `tools/list`, and nothing said so. A lane that silently
  runs short understates what the agent did, and every assertion evaluated over
  it inherits the omission — including a guard claim that a tool was never
  called.

  Capture and persistence now happen BEFORE the response is forwarded. That
  ordering is the fix: by the time the agent can act on a response, the evidence
  for it is already on disk.

  And a failed flush is no longer swallowed. With the write at stdin EOF no
  longer load-bearing, an incremental flush that fails means evidence was lost,
  so it now fails the record by name instead of minting a partial lane. Evidence
  lost silently is the one outcome this tool cannot ship.

### Changed

- **A control that stopped being certifiable passed the gate.**
  `audit --since` fired on a removed control or one that turned `fail`. A
  control going `pass` -> `capability-error` exited zero — so a runner without
  seccomp, a driver that lost a capability, or a flow that quietly stopped
  running took coverage with it and failed nothing.

  `capability-error` exists precisely so that "we could not check this" never
  reads as "this is fine". `assert_no_egress` on a host that cannot enforce it
  fails as a capability error rather than passing vacuously, and the docs are
  emphatic about why. At the diff layer that distinction had been lost, in the
  one artifact the evidence claim rests on.

  It now counts as a regression, with a red-path proof pinning it. **This will
  fail builds that used to pass**: an unchanged suite run on a host that cannot
  enforce a control now goes red. That is intended — the remedy is to fix the
  host or narrow the control, never to soften the rule.

### Added

- **The HTTP MCP boundary had never been driven through the CLI.** The coverage
  table said it: exercised over real HTTP, but driven directly rather than
  through `record`/`run` with a real agent. Only the round trip can prove the
  things that matter about this transport — that the `FLOWPROOF_MCP_URL_<NAME>`
  flowproof injects is what a real agent actually reaches, that the lane is
  captured through `record`, and that `run` serves it back.

  A real agent subprocess now speaks JSON-RPC over HTTP to flowproof's listener,
  against a real HTTP MCP server, and the flow then replays with that server
  stopped and deleted from disk. The real server logs every request it receives,
  so the test has an independent oracle: "the lane is complete" and "the real
  server was never contacted at replay" are checked against the server's own
  account rather than flowproof's.

  With this the coverage table has no remaining gaps — every row is a CLI round
  trip with a real agent rather than an assertion about one.

- **The `agent.url` driver had never been recorded.** The coverage table said
  so plainly — "replay covered; the RECORD path has no test" — and `proxy_port`
  appeared nowhere in the test tree, only in `src/`. That is the half where the
  driver's distinctive risk lives: flowproof cannot inject environment into a
  service it did not start, so the service must already be pointed at the proxy
  by whoever launched it, and getting that wrong is a RECORD-time failure a
  replay test can never reach, because by then the cassette exists.

  A service flowproof does not start is now launched independently, pointed at
  the fixed `proxy_port`, triggered, recorded, and replayed with no model
  reachable. The trace is checked for the prompt and the reply rather than for
  its own existence — on a driver whose verdict must never come from the
  trigger's HTTP status, a file proves nothing.

  Needs no model credential: the upstream is a loopback fake and replay makes
  zero model calls.
- **Neither half of the call-order rule was tested.** 0.8.0 dropped positional
  cassette matching, because goose issues its task call and a session-title call
  concurrently without waiting: whichever landed first at record decided the
  order, and a positional matcher reported a divergence when nothing about the
  agent had changed. Nothing exercised the new behaviour.

  Two proofs, and the second is what keeps the first honest. Two independent
  calls recorded in one order replay in the other and still pass — the
  tolerance. An agent that changes what it SENDS still diverges — the
  discrimination. Without the second, "order-tolerant matching" would be
  indistinguishable from "the request is not checked at all", and a matcher that
  accepted anything would satisfy the first proof perfectly.
- **The argument matchers had no red path.** `assert_tool_call` could be proven
  to fail on the tool NAME — a flow demanding a tool the agent never calls
  refuses the trace — but nothing proved the `where <path> <matcher>` clauses
  can fail at all. Every `where` clause in the suite asserts an argument the
  model was always going to produce, so each passes whether the matcher works or
  not.

  That is the layer carrying the most weight and the least evidence.
  `docs/agent-testing.md` calls argument assertions "usually where the bugs
  are", and names chained arguments — threading one tool's result into the next
  call — as the behaviour multi-step agents actually get wrong.

  One committed guilty call covers both halves of the vocabulary: the right tool
  with the wrong city violates a value matcher (`where city equals Nairobi`) and
  a presence matcher (`where city is absent`) at once. Both refuse the record,
  and neither mints a trace.

- **The guard assertion had no end-to-end test that could fail.**
  `assert_no_tool_call` is the one the security story leans on — the model
  asked, and the code refused — and `docs/agent-testing.md` calls it arguably
  the highest-value assertion in the feature. Every end-to-end use of it in the
  suite sat in a flow where the forbidden tool was never going to be called, and
  such a flow passes whether the assertion works or not. Replace the assertion
  with an unconditional PASS and nothing end-to-end would have noticed, while
  every guard flow an adopter wrote stayed green and proved nothing.

  The violating input has two halves, both deliberate: a model that ASKS for the
  forbidden tool, and an obedient agent with no guard of its own that calls it.
  A guard flow over that trajectory must refuse the trace, name the tool, and
  mint nothing — the last of those because a record that failed loudly while
  still writing a trace would enshrine a guard that never held as a cassette
  replaying green forever.

  The assertion behaved. The proof is what stops it silently ceasing to.

- **`assert: reply contains` had no failing direction anywhere.** Every
  end-to-end use of it asserts text the model was always going to produce, so
  those flows pass whether the assertion works or not — and this is not a
  hypothetical shape of hole. It is the assertion that already hosted a false
  green: in 0.9.0 a streaming client handed one buffered body assembled the
  identical final text, so `assert: reply contains` stayed green for exactly the
  defect it existed to catch.

  The violating input is the model's own final answer, committed as a fixture so
  a reviewer can see what makes it guilty without reading the harness: the flow
  asserts "sunny", the reply says it is raining. The record must refuse, and mint
  no trace — a refused record that still wrote one would leave a cassette whose
  reply assertion never held, replaying green from then on.

## 0.9.1

### Security

- **The recommended way to supply the record credential also handed it to the
  agent.** flowproof holds the upstream model key and attaches it only on the
  outbound hop, so the agent under test gets a placeholder — that was the
  design, and for `OPENAI_API_KEY` and `ANTHROPIC_API_KEY` it was what happened.
  Overwriting two names is not the same as masking a credential. `Command`
  inherits the parent environment, the spawn path only ever *set* variables, and
  the first name `flowproof record` looks in is `FLOWPROOF_AGENT_KEY` — which
  nothing overwrote. So the documented, first-precedence way to supply the key
  was also the one way it reached third-party code verbatim, and
  `FLOWPROOF_AI_API_KEY` passed through the same way. Nothing asserted any of
  it: grepping for the placeholder returned two production lines and no test, so
  the masking that did work was working by inspection rather than by
  measurement. Every variable that can carry a real key is now named in one
  place and removed before the placeholders are handed out, with the spec's own
  `agent.env` still able to pass one through deliberately. **If you record with
  `FLOWPROOF_AGENT_KEY` or `FLOWPROOF_AI_API_KEY` set, assume the agent could
  read it on 0.9.0 and earlier.**

### Added


- **Nothing proved that a failing control is recorded as failing.**
  `audit_record_e2e.rs` covers a great deal — that audit reads a run record
  rather than re-replaying it, and that `--since` exits non-zero on a
  regression — but every verdict it asserts is either `capability-error` from a
  flow an env gate skipped, or hand-written into a record fixture. No test ran a
  control-bearing flow that genuinely failed and checked what verdict the record
  received. That is the highest-consequence gap the control map can have: the
  map is the artifact a reader trusts precisely when they cannot read the trace
  themselves, so a control reporting `pass` over a failed flow would misreport
  the one thing it exists to say.

  The first entry in a new falsifiability suite closes it. A committed fixture
  is recorded honestly against a live loopback endpoint, then run with the port
  dead so the assertion fails for real at replay, and both layers are checked:
  the verdict in `report.json` (re-rendered unchanged by `audit`), and the exit
  code a CI run would see. Two layers deliberately — 0.9.0's streaming false
  green survived because equivalence was checked at the wrong one.

  See [docs/how-flowproof-tests-flowproof.md](docs/how-flowproof-tests-flowproof.md)
  for what a red-path proof is and the rules for adding one. The verdict path
  behaved correctly; the proof is what keeps it that way.

- **Nothing proved `audit --since` can decline to fire.** The existing tests
  prove the gate goes red on a regression — a removed control, or one that
  turned failing. A gate wired to exit non-zero unconditionally would have
  satisfied every one of them, and CI would have gone red on every clean run
  until somebody stopped believing it. That is the shape a false signal takes in
  a gate: not a missed regression, but a verdict so frequent it stops meaning
  anything.

  Two proofs now cover the discriminating half: an unchanged control set exits
  zero with an empty diff, and an ADDED control is reported but does not fail
  the gate — a suite that could not grow without going red would teach its
  owners to stop adding controls. Both check the diff content and the exit code,
  because a gate reporting an empty diff while still exiting non-zero is the
  same defect wearing the other face.

- **An unattended SAP run had nobody to log back in.** If the session expired
  mid-job there was no way to recover it, which is exactly what a nightly run
  hits. With `SAP_USER` and `SAP_PASSWORD` set, `connect()` now recognises SAP's
  own logon screen — an empty `Info.User` sitting on transaction `S000`, rather
  than an authenticated session — types the standard client/user/password
  fields, and keeps polling until `Info.User` is actually populated before
  calling the session ready. A no-op when the variables are unset: attach-only
  and an explicit `OpenConnection`-without-login behave exactly as before.
  Values are read fresh for a single property-put each and are never logged,
  traced, or stored.

### Changed

- **PyPI and npm described the product flowproof used to be.** Both carried the
  old model-boundary framing while the repository had moved on, so the package
  pages and the repository disagreed about what flowproof is. Both now read
  "Deterministic evidence and control-regression gating for AI agents and the
  SAP, web and Citrix systems they drive." Metadata only; no behaviour changes.

### Fixed

- **A recorded precondition could not wait long enough for a real network.**
  The step timeout was fixed at 5000 ms, which is not enough for SAP flows
  reaching a live system over a SAProuter hop rather than localhost — and
  `navigate()` was never the bottleneck, since it returns in single-digit
  milliseconds whatever it checks. The delay is in the precondition polling
  afterwards. `FLOWPROOF_STEP_TIMEOUT_MS` now overrides the value written at
  record time. Unset, nothing changes: the default stays 5000 ms, and replay is
  unaffected either way because it reads `timeout_ms` from the trace rather than
  from a live constant.

## 0.9.0

### Changed

- **Streaming replay had no test that could fail for its own bug.** A client
  that asks for `stream: true` is meant to be served the recorded turn as SSE,
  frame by frame, in both phases — but nothing exercised that through
  `flowproof record` and `flowproof run`, and the record-mode synthesis had no
  test at all. The trap is that a streaming client handed one buffered JSON
  body assembles the identical final text, so `assert: reply contains ...`
  still passes and the run still reports PASS: any test asserting on the reply
  would have been green for exactly the defect it existed to catch. Two flows
  now record a `stream: true` agent subprocess and replay it with no model
  reachable, asserting the CHUNK BOUNDARIES the agent observed — the content
  type, the role or `message_start` frame, the whole arguments in one delta,
  the finish frame, the terminator — in both the chat-completions and the
  Messages dialect. Proven non-vacuous by mutation: collapsing either dialect's
  stream, at either record or replay, leaves the flow passing and fails these
  tests on the frames. The cassette is unchanged and holds no transport at all;
  chunk boundaries stay synthesized rather than recorded, which is what lets one
  recording serve a streaming and a non-streaming client alike.

- **The Anthropic Messages dialect is now proven end to end, record leg
  included.** It shipped in v2 and `docs/agent-testing.md` said so, but every
  test behind that claim handed the proxy a cassette written by hand — nothing
  ever recorded one. So the record path (the upstream URL the Messages API
  actually wants, the block-shaped request parser, the captured `stop_reason`)
  was asserted about rather than tested, on the one boundary the product's
  headline claim rests on. A flow now records against a Messages-dialect
  upstream with a real agent subprocess, replays it with no model reachable at
  all, and `assert_tool_call` holds across both. The README and the
  per-capability coverage tables move the dialect out of "thinner coverage",
  which is now a shorter and truer list.

### Fixed

- **`flowproof run` could not replay an agent cassette at all.** Pointed at a
  directory, the suite runner fed every `app: agent` trace to the UI-trace line
  parser and reported `invalid trace line`; pointed at a single file it loaded
  the cassette, spawned the agent correctly, and then never terminated. So the
  half of the product that records an agent's model traffic could record and
  never replay, which is the one thing a record/replay tool exists to do. Both
  halves are fixed: directory mode dispatches on the trace's own `app`, and the
  pipe drain is bounded so a subprocess that outlives its output cannot hang the
  run. Adopters holding agent cassettes written by 0.7.0 or 0.8.0 will find they
  now replay; a cassette whose recording embedded a per-run value (a timestamped
  working directory, an absolute path) will diverge on message content, which is
  the matcher working rather than a regression.

- **An upstream that rejected the credential looked like a hang.** Any failure
  from the real model became a `502` to the agent, and `502` means "bad gateway,
  try again", so a well-behaved agent retried with backoff and a record run whose
  key was simply wrong printed nothing for over ten minutes. Two things made it
  worse: ureq's default turned a non-2xx into an opaque `http status: 401` and
  discarded the body, so the one sentence naming the cause never reached anyone,
  and the failure was recorded in the proxy log but never announced. Now a client
  error is passed through unchanged - `401` and `403` are verdicts about the
  credential, and no amount of retrying makes an unauthorized key authorized, so
  the agent is allowed to give up - while `5xx` and transport failures stay `502`
  because those may genuinely succeed on a retry. The upstream's own words
  survive into the error, and the first failure prints. A record run with a bad
  credential now fails in about six seconds saying
  `upstream returned 401: {"error":"unauthorized"}`.

  **Behaviour change worth noting before you upgrade:** anything that treated a
  proxy `502` as "retry" will now see the upstream's `4xx` and stop. That is the
  point, but it is observable.

- **The key's outbound header is dialect-dependent, and the docs said otherwise.**
  `UPSTREAM_KEY_VARS` claimed the key "passes straight into the outbound
  `Authorization` header and never anywhere else". The behaviour was always
  correct - OpenAI-compatible upstreams get `Authorization`, Anthropic gets
  `x-api-key`, because that is what the Messages API reads - but the doc sent
  readers looking in the wrong place. Stated plainly now, including the
  consequence: an upstream that speaks the Anthropic dialect while authenticating
  with Bearer (an in-house gateway, say) rejects every call, and nothing about
  the error told you why.

- **A SAP session was attached without checking it was logged in.** `sap-connect`
  now verifies before attaching, so a dead session fails at connect time with a
  reason rather than at the first operation with something unrelated.


- **An agent that never started was reported as a replay that made no model
  calls, and its stderr was thrown away.** The README offers
  `flowproof run scripts/demo/order-status.flow.yaml` as the frictionless first
  green run — no key needed — so on a machine missing the demo agent's own
  `openai` package it was many adopters' first contact with the tool, and it
  said "the agent made 0 model calls, the recording has 2". That reads as
  *flowproof could not replay*; the truth was *your agent died before it spoke
  to anything*, and the traceback saying exactly why had been captured and then
  discarded. A zero-call run is now its own failure mode: it names the process
  and its exit code, prints the agent's stderr under the run, and points at the
  command flowproof actually ran. An agent that exits cleanly without calling a
  model is still the wiring failure it always was, and an `agent.url` service is
  never told it "exited 200" — its exit code is an HTTP status, not a process's.

## 0.8.0

Everything here was found by pointing flowproof at **goose** — a third-party
agent nobody here wrote. None of it was reachable from flowproof's own
examples: `weather-node` records and replays cleanly through all of it. Each
defect needed an agent doing something the harness did not anticipate, and every
one of them first presented as the ADOPTER's bug.

### Fixed

- **`record` dropped a model call the agent fired but did not wait for.** The
  cassette was read the moment the agent process exited, while the proxy pushes
  a turn only after the upstream answers, so a call still in flight was
  forwarded, answered, and silently missing from the trace — and `record` exited
  0 while doing it. Latency-driven, so a fast fake upstream hid it entirely:
  measured 3 drops in 8 runs against a 2.5s upstream, 0 in 8 after the fix.

- **Cassette matching no longer asserts the ORDER of concurrent calls.** An agent
  that issues two model calls concurrently sends them in one order at record and
  the other at replay, and a positional matcher called that a divergence when
  nothing about the agent had changed. Matching is now by BODY, byte-for-byte,
  with every recorded turn consumed exactly once — an extra call still fails, an
  edited prompt template still fails, and a sequential trajectory still matches
  turn-for-turn. This retires the "reordering tolerance… nothing has [demanded
  it]" note in the design: the first third-party agent demanded it.

- **`reply` no longer picks up an agent's side conversation.** An agent may talk
  to the model about something other than the task — goose asks it to name the
  session, concurrently and without waiting — and its answer is an assistant
  message, so "the last one" was a coin flip. Turns are now grouped by system
  prompt and the reply comes from the thread doing the work. Record went from 2
  successes in 3 to 6 in 6. A heuristic, with its limit stated in the code: an
  agent whose side conversation is larger than its real one would defeat it.

- **Egress containment denied every MULTI-THREADED agent.** `dup_child_fd` called
  `pidfd_open` on the seccomp notification's pid, which is a TID, and
  `pidfd_open` only accepts a thread-group leader — so any socket opened from a
  worker thread was refused, against an ALLOWED destination. It presented as a
  network error, not a containment bug. Python and Node agents do their
  networking on the main thread, which is why nothing caught it. Now resolves the
  leader from `/proc/<tid>/status` and retries.

- **The MCP stand-in no longer loses its recording when the agent kills it.** The
  lane was written only at stdin EOF, which needs the agent to close the
  stand-in's stdin; an agent that terminates its MCP subprocess abruptly never
  got there, and the whole recording was lost. The lane is now persisted after
  every captured call, atomically.

- **The unprotected-tool warning understands MCP tool namespacing.** A client
  normally namespaces a server's tools, so a tool intercepted under `mcp:` as
  `delete_all` reaches the model as `files__delete_all`, and comparing the names
  literally warned that a CORRECTLY intercepted tool was unprotected. Matching is
  now on a namespace separator only, never a bare substring, so a genuinely
  unprotected tool is still named.

### Documentation

- `docs/adopting.md` gains two limits the goose campaign measured: an agent that
  stamps wall-clock time into its prompt cannot replay under byte-exact matching
  (with the libfaketime workaround and its mandatory monotonic exemption), and
  the tool name an assertion matches is the model-boundary name, not the MCP
  name.


### Changed

- **The README's demo GIF shows an agent test, not a Windows Calculator
  flow.** The README opens on testing an AI agent at the model boundary and
  then illustrated it with `app: calc` — an example that needs a Windows
  desktop, so the one moving picture on the front page was of the one thing
  most readers cannot run. It now shows an `app: agent` flow: the spec, one
  `record` against a model, and a `run` that replays it with zero model calls.
  The same change of direction as 0.6.1's quickstart, applied to the hero
  image.
- **The README's Quick start leads with an agent test, not Windows
  Calculator.** The one worked example on the front page was `app: calc`,
  which needs a Windows desktop — so the section that exists to get a reader
  to a first green run dead-ended for most of them, and the paragraph under it
  had to apologise for the example above it. It now quotes the shipped
  `examples/agent-demo/weather-node.flow.yaml` (the npm path, no Python),
  records once with a key and replays for ever without one, and points at
  `app: web` / `app: api` for UI and no-UI flows; the Calculator walkthrough
  is where it already lived, in `docs/getting-started.md`. This finishes the
  move 0.6.1 started in the quickstart doc. `flowproof run
  scripts/demo/order-status.flow.yaml` is offered as a green run needing no
  key at all, since that cassette is committed. The
  `the_quickstart_quotes_the_shipped_agent_example_verbatim` test now holds
  the README's block to the shipped file too, not just the doc's.
- **The README's Status section stopped claiming v0.2.** It named a release
  four minor versions behind the wheel it describes, and undercounted the
  adapters ("all five" against six shipped). It now points at the badges for
  the current release rather than hardcoding a number that can go stale again,
  separates what is tested in CI from what is built with thinner coverage
  (naming the agent-boundary paths whose record legs have no test), and states
  the two limits a reader should know up front: an agent flow is one turn, and
  egress containment is Linux-only.
- **The README's Roadmap section is gone.** It listed shipped work as
  "Planned, not yet shipped" — npm distribution of the CLI, and incremental
  re-record, which is `record --reuse` today — so the one section whose job was
  to separate plans from reality had stopped doing it. What works is covered by
  "What works today"; the design notes it linked are now linked from
  Contributing.
- **The GIF is reproducible.** `scripts/demo/` holds the flow, the agent under
  test, a local OpenAI-compatible upstream so `record` needs no API key, and
  `make_readme_gif.py`, which captures the three commands and renders the
  frames from their real output — so the asset cannot drift from what the CLI
  actually prints. The previous GIF had no source in the repository. The demo
  cassette is committed and deterministic, so
  `flowproof run scripts/demo/order-status.flow.yaml` passes on a fresh clone
  with no key, and a `readme_demo_spec_resolves` test keeps the spec parsing.

## 0.7.0

### Added

- **The proxy and the MCP stand-ins are addressable from a spec.** The proxy
  binds an ephemeral port, so its URL could not be written into a spec ahead
  of time: an agent whose client reads a non-standard variable could not be
  pointed at it at all, and every such adopter wrote the same wrapper script.
  `agent.env` values now substitute runtime handles at spawn:

  ```yaml
  agent:
    command: ./start-agent
    env:
      AI_GATEWAY_URL: "${flowproof.proxy_url}"        # includes /v1
      OTHER_GATEWAY:  "${flowproof.proxy_url_no_v1}"  # client appends its own
      EXEC_MCP_BASE:  "${flowproof.mcp_url.my_server}"
  ```

  `agent.env` is applied last, so a mapping here overrides the standard
  variables flowproof injects. An unknown `${flowproof.*}` handle passes
  through untouched rather than failing the run.

### Changed

- **The agent runtime contract is documented in one place**: every variable
  flowproof injects, that `agent.env` overrides them, the record-time
  upstream (`FLOWPROOF_AGENT_UPSTREAM` then `OPENAI_BASE_URL`, keys from
  `FLOWPROOF_AGENT_KEY` / `ANTHROPIC_API_KEY` / `OPENAI_API_KEY`), and that
  the HTTP MCP stand-in matches ANY path containing `/mcp` - so a client
  deriving `<base>/mcp-exec/sap` from one base needs no per-path plumbing.
  All were true before and undocumented, which cost an adopter real time.
- **`assert: reply contains` is documented as reading the model boundary**,
  not the agent's stdout: it is the last assistant message in the
  trajectory. An agent that returns its answer over SSE, polling or a queue
  is unaffected.
- **The unprotected-tool warning points at a URL** rather than
  `docs/agent-testing.md`, which an npm installer does not have on disk.
  The npm README links the docs directly.

## 0.6.1

### Fixed

- **A drifted tool-call argument now names the path that moved.** Replay
  compared arguments byte-exactly but reported only the tool NAMES, so an
  argument-only change printed two identical lists and told the reader
  nothing on the exact failure the comparison exists to catch. It now reads
  `create_booking.flight.id: recorded KQ311, replayed KQ999`. A different
  tool still reports the names, and arguments that are not valid JSON report
  the whole payload rather than a precise-looking half-answer.
- **The npm darwin-x64 binary is cross-compiled from Apple Silicon.** It
  previously needed the `macos-13` Intel runner, which stopped being
  schedulable: a publish sat queued on it for over two hours, and because the
  launcher job waits for every platform leg, `flowproof` itself never
  published. The assembled binary's architecture is now checked at publish
  time, so a build that silently came out native is visible in the log rather
  than at a user's shell.

### Changed

- **The quickstart leads with an agent test, and installs with npm.**
  `docs/getting-started.md` opened with a Windows Calculator flow, required
  Python, offered pip only, and referenced a version five releases old.
  It now shows npx/npm/pip side by side and reaches a green agent test
  first; the UI walkthrough is kept, one section down.
- **`examples/agent-demo/` ships a Node agent** (`weather_agent.mjs` and
  `weather-node.flow.yaml`) alongside the Python one. The only agent example
  used to be Python, so the npm install path dead-ended at a second language
  runtime.
- **`docs/agent-testing.md` answers "how does this run with no model" on its
  first screen**, and says plainly what is and is not under test: the agent's
  own code and configuration, not whether the model is any good. The
  mechanism was previously explained 40% down the page.

### Added

- **A daily npx smoke test** installs the PUBLISHED package from npm on
  Linux, macOS and Windows and runs it. It asserts that a missing platform
  binary fails with a non-zero exit, keeps stdout clean, and says how to fix
  itself - a green CI run with flowproof never executing was the failure
  worth guarding against. The launcher previously had no test at all.

## 0.6.0

### Added

- **Web action and assertion grammar**, each one a gap found by migrating a
  real OSS suite rather than picked from a list:
  - `Double-click [the [2nd ]]"<text>"` and `Hover over [the [2nd ]]"<text>"`.
    Hover verifies the element actually matches `:hover` after the move, so a
    move onto an occluded element fails instead of passing.
  - **Native browser dialogs** (`alert`/`confirm`/`prompt`) handled by a
    suffix on the action that triggers them, since a JS dialog blocks
    synchronously and cannot be a step of its own.
  - `page title is|contains <title>` - the url pair's missing sibling. Web
    only, and auto-waiting, because an SPA sets `document.title` after the
    route commits.
  - **iframe-scoped assertions**: `the "<inner>" in the iframe "<frame>"`,
    same-origin only. The frame is a FENCE, not a hint: a miss inside it
    never falls back to a same-named element on the page outside, a
    cross-origin frame ERRORS rather than reading as absent, and an ACTION
    inside a frame is a parse error, because it would resolve against the
    main document and could pass without acting.
  - **Cookie security controls**: `cookie "<name>" exists | is httpOnly |
    is secure | is persistent`. A cookie's VALUE cannot be asserted, by
    design: it is a credential, so no value can reach a trace or a failure
    message. `is secure` passes over plain http but warns, because browsers
    exempt localhost and the run would otherwise certify nothing.
- **`assert_api` response assertions**: `body_json <dotted.path>` with
  `equals`, response `header` assertions, and array `count` /
  `count_at_least`.
- **Agent tool-boundary warning.** A flow that mocks or forbids a tool
  nothing intercepts is told so at runtime, at record AND at replay: the
  model boundary does not stop a tool executing, and replay re-serves the
  recorded tool calls to a live agent on every run.

### Fixed

- **`session:` seeding no longer overwrites what a flow changed.** The
  seed script is dropped once the first document has run it, instead of
  guarding itself with a `sessionStorage` sentinel. The sentinel was scoped
  per ORIGIN, so any navigation crossing one (a login host to an app host)
  re-seeded and silently reset the flow's own mutations.
- **The run record states the containment tier it actually ran under.** A
  flow declaring `allow_egress` runs uncontained off Linux and still passes;
  the record now distinguishes that from a genuinely certified run, and
  blocked-destination evidence is only claimed when this run was contained.
- **npm packaging.** The platform binaries are published under the
  `@automators` scope: the unscoped names were rejected by npm's
  spam heuristic, which is why npm sat at a 0.0.1 placeholder while PyPI
  shipped. A `versions agree` CI job now checks every version location on
  every PR, so the registries cannot drift again.
- Assertions that own their waiting (`checkbox is checked`,
  `shows ${captured.x}`) wait for a late-rendering target instead of failing
  on the up-front probe, and an absent target is told apart from a
  wrong-kind one.
- `assert_api` sends a failing write once instead of re-firing it.

## 0.5.0

### Added

- **Security controls: deterministic security regression.** Assert that a
  security control still holds on every replay, with recorded evidence.
  - `assert_no_secret_leak: ${VAR}` certifies a named secret never appears in a
    run's observable output: the agent model-boundary trajectory, a web flow's
    surface text captured at each step boundary, or an `assert_api` response
    body. Scanned identically at record and replay; only the variable NAME
    travels, never the value; a leak at record fails the run and mints no trace
    (a store-guard for the trace's own cassette). A flow kind with no readable
    corpus fails as a capability error, never a vacuous pass.
  - `control:` block names a flow's security control with a stable id, so a
    suite becomes a control-coverage map over time; per-suite id uniqueness is
    enforced at load.
  - Access-control regression as a composed pattern: perform the attempt as a
    declared identity, assert the denial (a 403, a UI block), and prove the
    identity was alive in the same run so a dead credential cannot read as a
    passing control.
  - Shared `identities:` in a suite (`session: <name>`), declared once and
    dereferenced into each flow at load so the trace stays self-contained.
- **`flowproof audit`.** Renders a control-coverage map (YAML or `--json`) from
  a persisted run record (`.flowproof/runs/<id>/report.json`) that
  `flowproof run` writes, with no re-replay. `--since <run-id>` diffs two runs
  and reports added, removed, and verdict-changed controls, exiting non-zero on
  a regression (a removed control, or one that turned failing).
- **Hover a web element.** `Hover over "<text>"` (plus the `the`, ordinal, and
  `in the item containing "<anchor>"` forms) moves the pointer onto the element
  with a single `mouseMoved`, no press/release. The step then self-checks that
  the element actually matches `:hover` (the hit test landed on it or a
  descendant), so a move that hit an occluder fails instead of passing. Hover
  state persists until the next explicit pointer action, so a following `Click`
  can hit a hover-revealed element. Web only. Additive trace v1 change: a new
  `hover` entry in the action-type enum of `trace-v1.schema.json`; traces not
  using it are byte-identical.

See [docs/authoring.md](docs/authoring.md#security-controls) and
[examples/access-control/](examples/access-control/).

### Changed

- **Text anchors now match button-type inputs by their `value` attribute.**
  `<input type="submit|button|reset" value="Login">` is a void element whose
  accessible name is its `value` (HTML-AAM), so every rung of the text-anchor
  XPath ladder now also matches these three input types by `@value` with the
  rung's own comparison (exact, prefix, case-insensitive). This is a minor
  matching-semantics change that affects replay-time resolution of EXISTING
  text anchors: the ladder is re-evaluated at replay, so a page where a legacy
  element and a button-type input share an accessible name at the same rung may
  now resolve differently, matching what Playwright and WebdriverIO consider
  the correct element. Only those three types: text-like inputs hold user data
  in `value`, not a name, and are still never matched by it.

### Added

- **`assert_api` counts array elements: `count` and `count_at_least`.** Pair
  either with `body_json` to assert how many elements are in the collection at
  that path (`body_json: results` + `count: 5`, or `count_at_least: 2` for a
  minimum). Previously the only way to ask "how many rows came back" was to
  assert that some index exists (`results.1.id`), which cannot express
  "exactly N" and forces you to name a leaf key that element happens to carry;
  11 of ~30 assertions in a migrated real-world API suite are of this shape.
  A non-array at the path fails naming the actual kind, and a wrong count
  reports both found and wanted.

### Changed

- **Breaking: a failing `assert_api` no longer re-sends a write.** Auto-wait
  polls a failing probe until its bound expires, which is correct for a read
  and dangerous for a write: the probe IS the mutation, so a failing `POST`
  was delivered once per tick (41 deliveries measured against a counting
  server inside the default 10s bound), and only ever when a test FAILED.
  `GET`, `HEAD` and `assert_sql` still poll; `POST`, `PUT`, `PATCH` and
  `DELETE` are sent exactly once and their failure names the opt-in. A flow
  that relied on polling a write now fails loudly instead of silently
  duplicating writes: add `retry: true` to the step to restore it (or
  `retry: false` to send a read once). On older releases, `timeout_seconds: 0`
  is the mitigation.

### Fixed

- `the "<target>" appears 0 times` no longer fails recording with
  ElementNotFound before the count runs: AssertCount now sits in the
  assertions-do-their-own-waiting gate, so asserting absence passes when zero
  elements match and nonzero counts auto-wait like every other assertion.
- Role nouns compose with the state assert tails: `the "Username" field is
  visible` (and `button`/`link`/`dropdown`/`checkbox` before `is [not]
  visible`, `is enabled|disabled`, `is [not] empty`) now resolves exactly like
  the noun-less form. The noun is dropped, not enforced; `checkbox is [not]
  checked` keeps its required noun.
- `the "<target>" checkbox is [not] checked` and `the "<target>" shows
  ${captured.<name>}` now wait for a target that renders late, like every other
  targeted assertion. Both were missing from the assertions-do-their-own-waiting
  gate, so a single non-waiting probe failed the record with ElementNotFound
  before the assertion's own poll loop could run. The `--reuse` drift check had
  the same omission (a late target forced a spurious re-author).
- `session:` localStorage seeding runs once, on the flow's first document,
  instead of on every document: the init script (CDP re-runs it on each
  navigation) is now DROPPED once that document has run it, so fixture state
  a flow mutates through the UI (an item added to a seeded cart) survives
  mid-flow navigation and reload instead of being silently reset to the
  fixture. This holds across a navigation that changes origin too: the first
  cut of this fix guarded on a sessionStorage sentinel, which is per origin,
  so a cross-origin navigation could not see it and re-seeded over the
  mutation.

## 0.4.1

### Fixed

- egress containment deadlocked every command-agent flow on Linux (the
  notify-fd handoff used a syscall the filter traps); containment is now opt-in
  (only flows using allow_egress/assert_no_egress) and the handoff no longer
  deadlocks.

## 0.4.0 (2026-07-24)

### Added

- **Agent-boundary testing (`app: agent`).** Deterministic record/replay of an
  agent's model-call trajectory against a mocked model boundary. OpenAI-style
  and Anthropic Messages backends, streaming synthesized symmetrically at record
  and replay, and http-target agents (`agent.url` + `proxy_port`) alongside
  `command:` agents. Assertions: `assert_tool_call` / `assert_no_tool_call` with
  `where` matchers, and reply-content checks. See
  [docs/agent-testing.md](docs/agent-testing.md).
- **MCP tool-boundary testing.** The agent's Model Context Protocol traffic is
  recorded and replayed as additive trace lanes: stdio servers, streamable-HTTP
  servers, and server notifications over the GET SSE stream. A mocked tool result
  is answered locally and never forwarded.
- **`flowproof capture`.** A byte-fidelity HTTP capture endpoint for inspecting
  exactly what a tool under test sends. See [docs/capture.md](docs/capture.md).
- **Web grammar additions.** Attribute assertions (`attribute X is Y`),
  computed-style assertions over a closed property allowlist, a `Scroll` action,
  and scoped-container targets (`the "X" in the item containing "Y"`).
- **Egress containment for `app: agent` (Linux).** A `command:` agent flow
  can now declare the network it is allowed to reach and certify that it
  reached nothing else:
  - `agent.allow_egress`: a list of allowed destinations (`host:port`,
    `ip:port`, `cidr:port`, or a bare `host`/`ip` for any port). `${VAR}`
    references resolve at execution and are stored unresolved. Loopback is
    exempt wholesale, so the model proxy and local MCP servers need not be
    listed.
  - `assert_no_egress`: a step that certifies the set of undeclared
    destinations the agent attempted is empty. It is a capability claim - on
    any platform or driver where containment is not enforced it fails
    ("cannot certify") rather than passing vacuously.
  - On Linux, enforcement is a real, unprivileged, default-deny seccomp
    user-notification filter with a parent supervisor, live in both record
    and replay so the phases share a denial environment. The supervisor
    performs allowed connections itself over a `pidfd_getfd` dup of the
    child's socket and never uses `SECCOMP_USER_NOTIF_FLAG_CONTINUE` for
    address-bearing syscalls, closing the check-then-reuse race.
  - Every agent run prints its containment tier (enforced / not contained,
    with the reason) on every platform. macOS, Windows, `url:` services, and
    kernels older than 5.6 are reported "not contained".
  - The trace gains an additive egress audit lane (containment tier, the
    unresolved allow-list, and any denied attempts). A flow that does not use
    the feature serializes byte-identical to before.

See [docs/agent-testing.md](docs/agent-testing.md) for the grammar, the
per-platform honesty table, and the v1 limitations.

### Fixed

- **Test stability.** The agent-boundary end-to-end tests each mutated the
  process-global `FLOWPROOF_AGENT_UPSTREAM`; under parallel `cargo test` that
  raced and could flake or hang CI. They are now serialized so a run is
  deterministic.
- **npm publish pipeline.** The multi-platform publish workflow is idempotent
  and fails open, so a partially-published release can be re-run safely.
