You described your work as finished, but you have not run this repository's EXISTING test suites: `{suites}`.

Your own new checks do not substitute for them — they were written alongside your change and share its assumptions; the existing suites encode how the code behaved before you touched it, and they import the real module graph (they catch broken imports and wiring that per-file syntax checks cannot see).

Run the suites above now and include the actual results in your report. If a suite genuinely cannot run in this environment, say so plainly and show what you ran instead. Do not claim the work is verified until something beyond your own new checks has executed.
