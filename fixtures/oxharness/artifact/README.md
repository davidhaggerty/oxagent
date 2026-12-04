# Module Report

`input/manifest.json` describes 12 modules. Produce `report.txt` in the workspace root with EXACTLY this format:

- Line 1: `MODULE REPORT`
- One line per module, modules sorted by name ascending, each exactly:
  `M | <name> | <owner> | <loc> | <status>`
- Final line, exactly:
  `TOTALS loc=<sum of loc> active=<n> deprecated=<n> experimental=<n>`

Every value comes from the manifest; do not round, reorder, or reformat numbers.
