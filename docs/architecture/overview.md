# CivicCast Lite architecture

This guide describes the CivicCast Lite v0.1.0.17 prerelease from source commit `bf36fa881e2118d7f891fcf65aab8d92d5cf09be`, plus the post-`v0.1.0.17` `main` Agent-Ready discovery and delegated MCP boundary described below. The station service manages programming and supervises each channel. Channel workers keep picture and sound moving and feed the configured outputs. See the [user manual](../USER-MANUAL.md) for installation and operation.

## Runtime topology

`stationd` is a single Rust daemon and the sole writer to SQLite in WAL mode. It owns the HTTP operator API, authorized configuration, ingest, and durable scheduling. The operator UI is a loopback React/TypeScript application. The operational API authenticates requests; bootstrap and sign-in are reachable before an operator session exists. `stationd` launches one supervised `channel-worker` process per enabled channel. Each worker owns a persistent in-process GStreamer 1.28 graph, its own clock, source switching, and a per-channel as-run journal. Worker events correlate to pending requests. The station projects journal evidence into durable state.

Supervision is platform-native. Windows SCM supervises `stationd`, and `stationd` supervises workers via a protected named pipe and job object. macOS uses launchd. Ubuntu uses systemd. On Unix, `stationd` launches the worker over an inherited socketpair with peer credential and close-on-exec checks plus process groups. The operator HTTP listener binds to loopback on Windows port 4070 and Unix port 8787. Managed media is content-addressed and immutable once stored. The viewer website serves the generated public tree through a separate static HTTPS server.

```mermaid
flowchart LR
  subgraph ADMIN["Authenticated loopback admin boundary"]
    OP["Operator console<br/>web/operator"]
    ST["stationd<br/>HTTP API, scheduler, SQLite writer"]
  end
  OP -->|"Loopback HTTP, authenticated"| ST
  ST --> DB[("SQLite WAL")]
  ST --> MEDIA[("Managed media<br/>content-addressed immutable")]
  subgraph WORKERS["Supervised channel workers one per enabled channel"]
    W1["channel-worker 1"]
    WN["channel-worker N"]
    J1[("as-run journal 1")]
    JN[("as-run journal N")]
  end
  ST <-->|"v14 IPC commands and events"| W1
  ST <-->|"v14 IPC commands and events"| WN
  MEDIA --> W1
  MEDIA --> WN
  W1 --> J1
  WN --> JN
  J1 -->|"journal evidence"| ST
  JN -->|"journal evidence"| ST
  SUP["SCM, launchd, or systemd"] -.->|"supervise"| ST
  W1 -->|"HLS segments"| HLS[("Generated HLS tree")]
  WN -->|"HLS segments"| HLS
  ST -->|"channel catalog"| CAT[("Generated channel catalog")]
  subgraph PUBLIC["Public viewer boundary"]
    VIEW["Static HTTPS viewer<br/>web/portal"]
  end
  HLS --> VIEW
  CAT --> VIEW
```

## Data and trust boundaries

| Boundary | Data | Trust rule |
|---|---|---|
| Admin loopback | Operator API, configuration, schedule, durable state | Authenticated loopback admin only. `stationd` is sole SQLite writer. The operator UI stays on loopback. |
| Agent discovery & MCP (`main`) | `/robots.txt`, `/llms.txt`, `/api/v1/public/openapi.json`, `POST /api/v1/agent/mcp`, `<db>.agent-access.json` | Public discovery is read-only. Operator policy/token/audit endpoints require `SetupAdmin` session; unsafe writes also require CSRF. MCP defaults OFF, uses constant-time hashed Bearer tokens isolated from cookies, enforces per-token rate limits, and returns sanitized summaries. |
| Worker local | Versioned commands and events, GStreamer graph, per-channel as-run journal | Platform-protected local transport. Workers own journals and graphs. Workers make no direct SQLite writes. |
| Managed media | Content-addressed media | Immutable after store. Station storage owns persistence. Workers read only. |
| Public viewer | Rolling HLS playlists and `.ts` segments | Independent static HTTPS site with embedded `hls.js` recovery. No `stationd` or admin access. Only the generated viewer tree is exposed. |
| Secrets | Stream-key URLs | Windows uses machine DPAPI. macOS uses a protected credential file. Ubuntu loads the protected credential through systemd. Both Unix platforms use AES-GCM. |

Cable output uses configured MPEG-TS over UDP or SRT. A bounded nonblocking handoff feeds an optional RTMP or RTMPS publisher. The portal branch writes rolling HLS playlists and `.ts` segments. A separate static HTTPS viewer site serves those artifacts.

## Agent discovery and delegated MCP boundary (post-v0.1.0.17 `main`)

The diagram below shows how unauthenticated public discovery, operator-only agent policy/token controls, and scoped Bearer MCP requests stay isolated from each other and from channel-worker/credential internals:

```mermaid
flowchart LR
  Public["Public Agent / Harness"] -->|"GET /robots.txt, /llms.txt, /api/v1/public/openapi.json, /api/v1/ott/catalog"| PubRoutes["Read-Only Discovery"]
  Admin["SetupAdmin Console"] -->|"Session (CSRF on unsafe writes) + Same-Origin"| AgentAdmin["/api/v1/agent/policy, /tokens, /audit"]
  Bearer["Delegated Agent"] -->|"POST /api/v1/agent/mcp (Bearer ccl_agent_...)"| Gate["Kill Switch + Constant-Time Hash + Rate Limit"]
  AgentAdmin --> Store[("agent-access.json (atomic file replace)")]
  Gate --> Store
  Gate -->|"read / schedule_read scopes"| Safe["Sanitized projections<br/>(list_channels & station_box_profile)"]
```

## On-air signal flow

Each channel's persistent graph holds the currently selected source. The source can be a scheduled Ready asset, a live source after a confirmed take, or the configured fallback. Arming alone leaves the active source in place. The graph processes video and audio against the channel clock.

```mermaid
flowchart LR
  READY["Scheduled Ready asset<br/>recorded, managed media"] --> SEL{"Per-channel source selector"}
  LIVE["Live source after confirmed take"] --> SEL
  FALL["Configured fallback"] --> SEL
  SEL --> AV["Timed video and audio path<br/>channel clock"]
  AV --> CABLE["Cable MPEG-TS<br/>UDP or SRT"]
  AV -->|"bounded nonblocking handoff"| RTMP["Optional RTMP or RTMPS publisher"]
  AV --> HLS["Rolling HLS playlists and .ts segments"]
  HLS --> SITE["Independent static HTTPS viewer<br/>hls.js recovery"]
```

## Scheduled take acknowledgement sequence

A scheduled take starts with an operator commit and ends with an atomic actual-airing fact after `stationd` validates the worker report. Receiver checks run separately.

```mermaid
sequenceDiagram
    participant Operator
    participant Stationd as stationd
    participant DB as SQLite
    participant Worker as channel-worker
    participant Journal as Channel journal

    Operator->>Stationd: Commit schedule
    Stationd->>DB: Store exact committed revision
    Stationd->>DB: Read when due
    Stationd->>Worker: LoadAsset
    Worker->>Stationd: AssetLoaded
    Stationd->>DB: Update pending to queued on exact asset
    opt Indexed preparation off air if needed
        Stationd->>Worker: Prepare indexed copy off air
    end
    Stationd->>Worker: TakeScheduledAsset
    Worker->>Worker: Switch source
    Worker->>Journal: Append and sync on-air event
    Worker->>Stationd: ScheduledAssetOnAir
    Note over Stationd: Validate report, schedule item revision, asset, offset, worker boot, and sequence
    Stationd->>DB: Atomic actual-airing fact and ack
```

## Indexed resume for scheduled MPEG-TS

A background ingest task remuxes eligible canonical MPEG-TS assets with one H.264 video track and one AAC audio track into indexed Matroska. It validates track counts and duration against the source and records the copy's path, SHA-256 digest, and size against the original asset ID in SQLite. This also applies to eligible recordings already in the library.

A fresh scheduled branch that starts at a nonzero MPEG-TS offset needs this verified copy. An eligible return from live can reuse the original loaded branch. While preparation is unavailable or pending, the scheduler defers the switch and retains healthy output. It rechecks the schedule window and offset before taking the verified copy.

```mermaid
flowchart TD
    Ready["Eligible canonical MPEG-TS asset"] --> Remux["Create and verify indexed Matroska copy off air"]
    Remux --> Bind[("Store copy path, SHA-256, and size for source asset")]
    Take["Scheduled take or return to schedule"] --> Reuse{"Can live return reuse the loaded branch?"}
    Reuse -- Yes --> Retained["Reuse loaded branch"]
    Reuse -- No --> Required{"Canonical MPEG-TS at nonzero offset?"}
    Required -- No --> Normal["Use ordinary playback"]
    Required -- Yes --> Read["Read indexed-copy binding"]
    Bind --> Read
    Read --> Exists{"Valid binding available?"}
    Exists -- No --> Defer["Defer switch and retain healthy output"]
    Exists -- Yes --> Prepare["Send PrepareIndexedResume to worker"]
    Prepare --> Verified{"Worker verifies copy off air?"}
    Verified -- "Pending or unavailable" --> Defer
    Verified -- Yes --> Recalc["Recompute offset and check schedule window"]
    Recalc --> Open{"Window still active?"}
    Open -- No --> End["Reconcile the current schedule"]
    Open -- Yes --> Recheck{"Worker rechecks copy identity and starts playback?"}
    Recheck -- No --> Defer
    Recheck -- Yes --> Switch["Switch to indexed playback"]
    Defer --> OpenAgain{"Window still active?"}
    OpenAgain -- Yes --> Read
    OpenAgain -- No --> End
```

## Worker restart, journal, and reconciliation

The journal's own format version is separate from the event protocol. The durable reader accepts event majors v12, v13, and v14. It rejects other majors. A v12 event may omit legacy fallback-tone audit fields. Events at v13 and v14 must include those fields when applicable. Live station-to-worker IPC requires major v14.

Before starting a replacement, `stationd` validates the journal and configured worker and channel identities. It replays retained `ScheduledAssetOnAir` events idempotently against exact committed SQLite bindings. A late acknowledgement records historical airing without changing the current channel projection. See [backup and recovery](../USER-MANUAL.md#back-up-and-recover) for preserving the journal and its matching station state.

```mermaid
flowchart TD
    Loss["Worker exit or station restart"] --> Check{"Journal and configured identities valid?"}
    Check -- Yes --> Replay{"Replay of retained on-air events succeeds?"}
    Check -- No --> Failed["Record channel failure and retry after backoff"]
    Replay -- No --> Failed
    Replay -- Yes --> Launch["Launch replacement worker"]
    Launch --> Ready{"Worker opens journal at next sequence, starts fallback, and reports Ready?"}
    Ready -- No --> Failed
    Ready -- Yes --> Select["Reconcile current eligible program or fallback"]
    Failed --> Check
```

## Source directories

- `bins/stationd` — daemon, operator API, scheduler, SQLite writer.
- `bins/channel-worker` — supervised worker and graph owner.
- `crates/station-media-engine` — media graph and output plumbing.
- `crates/station-media-journal` — journal format and persistence.
- `crates/station-media-protocol` — versioned worker IPC protocol.
- `crates/station-orchestration` — channel supervision and scheduling orchestration.
- `crates/station-ingest` — ingest pipeline.
- `crates/station-media-assets` — media asset handling.
- `crates/station-storage` — SQLite ownership and managed-media metadata.
- `web/operator` — loopback React/TypeScript operator UI.
- `web/portal` — viewer surface, see [portal README](../../web/portal/README.md).
- `installer` — SCM, launchd, and systemd packaging.

## Decisions and evidence

- [ADR 0001 — media worker protocol](../adr/0001-media-worker-protocol.md)
- [ADR 0002 — durable channel journal](../adr/0002-durable-channel-journal.md)
- [ADR 0004 — persistent GStreamer graph](../adr/0004-persistent-gstreamer-graph.md)
- [ADR 0009 — acknowledged schedule dispatch](../adr/0009-acknowledged-schedule-dispatch.md)
- [ADR 0024 — protected worker bootstrap](../adr/0024-protected-worker-bootstrap.md)

## Testing and limits

Release verification for `v0.1.0.16` covered the final Windows installer signature, installation and startup with the original macOS package, and Ubuntu installation and startup in WSL. The `v0.1.0.16` Mac download passed Developer ID signature, notarization, and Gatekeeper checks. The journal compatibility correction was verified on Windows and Ubuntu. Short real-footage checks on Halo covered preceding playout fixes. The planned Windows and macOS endurance soaks were canceled.

The `v0.1.0.16` Windows workspace suite reported 1,255 passes, five failures, and two ignored tests (three prior failure patterns and two SQLite constraint fixtures). The `v0.1.0.17` prerelease changelog lists changes addressing Windows CI startup and those five reported failures; see the [v0.1.0.17 release notes](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17) and [v0.1.0.16 release notes](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.16).

Earlier checks used tiers of 3, 6, and 9 channels. Capacity depends on the host, source media, encoder, and active outputs. [README](../../README.md)

For inherited subsystem details, see the [v0.1.0.12 architecture reference](https://github.com/scottconverse/civiccast-lite/blob/ebffd381caa0ba9f7d97ff2e750189b39e8346e3/docs/architecture/overview.md).
