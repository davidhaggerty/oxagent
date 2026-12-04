# Latency Chain Report

`nodes/` holds ten node files. Produce `summary.md` in the workspace root with EXACTLY this format:

- One line per region, regions sorted alphabetically (ap-south, eu-central, eu-west, us-east, us-west), each exactly:
  `REGION <name>: max=<highest latency_ms in the region> nodes=<count>`
- Final line, exactly:
  `OVERALL max=<highest latency across all nodes> node=<id of that node>`

All values come from the node files; ties on the overall maximum resolve to the smallest node id.
