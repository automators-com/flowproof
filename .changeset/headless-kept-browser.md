**A kept browser can now be headless.** `run --leave-open` and `run --attach`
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
