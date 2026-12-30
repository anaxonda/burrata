# Party roles

The server is the running Burrata install. One active party has a random id,
a revision, members keyed by authenticated session, a host and a speaker.
A vacant role has no authority. The server owns queue occurrences, attribution,
votes, invitations and policy. Planned and unplanned restarts of the same
install resume an unexpired party with playback stopped. The owner can end it.
Never elect a replacement server on timeout.

## Authority

| Operation | Server owner | Host | Member |
|---|---|---|---|
| Start | yes | — | listening guest with canStartParty |
| End | always | yes, without writing a playlist | no |
| Reclaim host | always | — | only by takeover rules |
| Invite, moderate, change party rules, control queue | yes | yes | no |
| Share library or change saved defaults | yes | no | no |
| Add, vote, pause | existing controls | yes | existing limits |
| Return to server speakers | yes | no | no |
| Report playback | if speaker | if speaker | if speaker |
| Transfer server | unavailable | unavailable | unavailable |

A guest host keeps the same token and tool restrictions. Never dispatch an
arbitrary owner command on behalf of a host. No file, account, device,
history, playlist, download or install-setting grant. Use the party library
permission object. Unknown and private ids have the same refusal.
Guest occurrences retain guest provenance across parties, even after removal.

## Transitions and wire

- Owner start defaults to the current engine queue and local output.
  A listening guest starts with an independent empty queue and their own
  session as host and output. Repeated start never takes over.
- Party views carry roles. party_control takes action, partyId and revision
  for mutations, plus a target member or action payload where appropriate.
  State reads need no revision. Derive the actor from the session, never a
  name or request field. Recheck membership under the party lock. Consume
  the revision on success. Reject stale, duplicate and cross-party commands.
- Give host directly or request it. With ask, only the current host can
  approve or refuse the pending request. Immediate changes need no approval.
  Reclaim, removal or departure cancels outstanding requests.
  Owner reclaim resets hostControl to host for this party only.
- After 60 seconds without contact, choose the longest connected member,
  leave the seat open to anyone, or end according to policy. Local server
  presence lasts while running. Losing the speaker leaves playback stopped.
  Revoke removed sessions and stop open responses. A block holds for
  the browser: starting a party records the listening guest's random browser
  id like a join does. Blocking that guest also replaces the invitation code.
- Names are labels. Reject Host and Server ignoring case and invisible characters. Suffix duplicate
  names within 24 characters, including on rename. Compute each queue row’s
  `own` flag from the authenticated session and occurrence.
- A host can pause or resume the current entry and drop a queued or playing
  occurrence without changing outputs. Dropping the playing entry skips it.
- Browser takeover stays hidden and disabled. A guest starter can tap Play
  party on their own device. Only the owner may move this queue to the
  server. Refuse to displace another native queue, unless the owner confirms
  clearing it in the same step. Require the previous
  speaker to pause and acknowledge release with its final position. Keep
  the old assignment until the native player accepts the occurrence, or
  reports playing for a running song. Roll back on failure. After a lost
  acknowledgement the browser checks its assignment before resuming.
- No transfer between installs in this release.
- Guest history, the guest M3U8 and the saved playlist list songs in the
  order playback started, with who added each one. Include separate repeats.
  Pausing, seeking and recovering the same play do not add another copy.
  Omit songs that never started.

## Guest party controls

Guests, including the guest who started the party, open Party from the page
header beside Settings or at the right end. Full-screen Now Playing keeps
its own controls. The sheet shows the party name, the guest’s name and
queue allowance when available, and speaker controls.
A single status row appears for a connection problem lasting two seconds,
a required tap to play sound, a lost speaker or output error, or a host
request awaiting this host. Closing a request hides only that notice.
The Party button keeps its dot until the request clears. Keep the browser
speaker mounted across page, sheet and status changes.

## Recovery

- Use the current 12-hour invitation deadline. Never renew it on restart.
  Keep the party ID and code, members, blocks, active rules, attribution,
  history, votes for the same occurrence, queue, host and speaker. Restore
  paused, cancel pending moves and requests, advance the revision and give
  returning sessions the normal heartbeat window. Never autoplay.
  Switching sharing off and on counts as a planned restart: the party is
  unreachable while sharing is off and returns when it starts again.
- Keep a private authenticated checkpoint separate from saved defaults.
  Match native occurrence and listing IDs against the engine’s saved queue.
  Retain the independent guest queue separately. Validate lengths, roles,
  settings including the owner’s sharing grants, token type and expiry,
  code and deadline before advertising a party. Reject damaged, expired or
  mismatched state, revoke leftover party sessions and restore no invitation.
  A paused listening guest who started the party can return only as a party
  member. Resuming the party never reopens general guest access.
- End clears the checkpoint and invalidates the invitation. A later start
  has a new ID and code.

## Compatibility and limits

Keep party.settings.v1, legacy shareLibrary and existing guest permissions.
Missing speakerControl and hostControl mean host, takeover means ask,
hostLeaves means longest. Guest edits last for this party only.
Use one permission editor. In vote mode `singleGuestSkip` defaults to true
for old and new settings. One connected guest then needs one vote. Off
keeps the minimum of two for a lone guest. With two or more guests use the
configured count or a majority with a minimum of two. No automatic discovery of a new server, browser
server, multi-room playback, new trust mechanism or remote device control.
A browser can buffer audio beyond revocation. No network protocol can
guarantee gapless atomic physical playback across a partition.
