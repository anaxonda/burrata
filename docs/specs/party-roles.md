# Party roles

The server is the running Burrata install. One active party has a random id,
a revision, members keyed by authenticated session, a host and a speaker.
A vacant role has no authority. The server owns queue occurrences, attribution,
votes, invitations and policy. Restart invalidates the party and its links.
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
| Assign speaker | yes | yes | if everyone |
| Report playback | if speaker | if speaker | if speaker |
| Transfer server | paired install only | no | no |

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
- After 60 seconds without contact, choose the longest connected member,
  leave the seat open to anyone, or end according to policy. Local server
  presence lasts while running. Losing the speaker leaves playback stopped.
  Revoke removed sessions and stop open responses.
- Play here prepares a target for the same occurrence and position. Keep
  the old output while the target awaits a tap and starts muted. Refusal,
  timeout, departure or changed occurrence cancels preparation. Fence late
  reports by session and revision. Stop old output before unmuting the new
  one. Sign speaker links only for current and next, recheck on use.
- Server transfer requires the existing authenticated encrypted peer
  channel and an acknowledged exclusive change of authority. Transfer
  queue references, attribution, votes, members and settings only. Require
  a fresh scan if sessions cannot resume. Never copy tokens, files or
  library rows. Omit this operation unless failure recovery can be tested.

## Compatibility and limits

Keep party.settings.v1, legacy shareLibrary and existing guest permissions.
Missing speakerControl and hostControl mean host, takeover means ask,
hostLeaves means longest. Guest edits last for this party only.
Use one permission editor. No automatic discovery of a new server, browser
server, multi-room playback, new trust mechanism or remote device control.
A browser can buffer audio beyond revocation. No network protocol can
guarantee gapless atomic physical playback across a partition.
