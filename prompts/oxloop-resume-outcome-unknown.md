The previous run was interrupted before this tool call's result was recorded,
so its outcome is unknown: the call may have executed, and any side effects it
could produce may or may not have happened. Do not assume it did not run, and
do not assume it completed.

If the call was read-only, retrying it is safe. If it could have changed state
(file writes, patches, commands, approvals), verify the actual state first,
then proceed or retry accordingly.
