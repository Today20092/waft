# Architecture backlog

Deepening ideas from the December 2026 architecture reviews that are not built yet. Each names the problem, the proposed shape and what blocks it. Remove an entry when it ships or is rejected (rejections that matter get an ADR).

The 6 December review's three strong candidates have their own issues and are not repeated here: the spec is #242, and its tickets are #243–#247.

## One module for both blob stores and their keep rules

**Problem:** about 25 call sites pick the send store or the inbox (ADR 0015), and each must pair it with the matching lease map. In one-store mode, start-up makes the two lease maps the same map. The rules that protect data from deletion are spread out: leases, partial-download tags, held tags, temp tags, the garbage-collection settings in `net`, and the partial-download sweep, which the holding loop runs. Three bugs came from this: 83c8b5d (ending a link shut down the store that sends use), e826523 (inbox garbage collection deleted a waiting offer's listing) and #484 (a receive took no lease, so another receive of the same files deleted them as it saved; fixed with a lease in `receive_blobs`).

**Shape:** one module owns both stores and states each purpose: keep for a send, keep for a receive or partial download, keep for a hold, release. One-store mode stays inside it. Test with an in-memory store.

**Blocked by:** nothing. The third bug (#484) has come, so this is due; do it when no other work is changing the transfer module.
