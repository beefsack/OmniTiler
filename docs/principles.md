# Principles

Durable project trade-off rules, approved by the user.

## Project Records

- [VISION.md](../VISION.md): why the project exists and its end goals (product and core architectural pillars).
- [docs/principles.md](principles.md): durable trade-off rules. Each has Intent,
  concise Rule bullets, Yields to (the principles that win on conflict, or
  `absolute`), and an optional Example; [Priorities](#priorities) is the general
  conflict order. A principle states the trade-off; mechanisms it implies go in
  the contract document, spec or decisions, linked.
- [Functional spec](spec/functional-spec.md) and
  [reference outcomes](spec/reference-outcomes.md): all user-observable
  behavior, as rows.
- [World contract](porting/world-contract.md): the normative core/platform
  interface (ownership, messages, apply and ordering rules, capabilities,
  version, conformance fixtures). Superseded contract versions and frozen
  fixture families are historical only, with no dual parser or compatibility
  shim.
- [docs/decisions.md](decisions.md): the current choice per topic between
  viable alternatives with lasting cost (product, architecture, contract),
  with why, alternatives rejected, key assumption and when to revisit.
  Replaced text lives in Git.
- `docs/changes/`: designs, evidence, measurements and status; deleted when
  done. [docs/backlog.md](backlog.md): pending work only, one line per item.
- Deletion: delete a document once nothing current needs it, after moving
  anything worth keeping into decisions, the spec, the contract document or
  code comments. Git is the only archive. Where a current record cites a
  deleted document as evidence, it keeps a one-line summary of the decisive
  fact and a GitHub permalink pinned to the last commit containing the file
  (https://github.com/beefsack/OmniTiler/blob/<sha>/<path>); purely historical
  links are dropped.
- Code comments: implementation choices and their reasons at point of use.
- Placement: observable behavior goes in the spec; a lasting choice between
  alternatives in decisions; the core/platform interface in the contract
  document; anything derivable from code or tests in a code comment or change
  record. State a thing once and link from elsewhere.
- Principles, spec behavior, contract shape and decisions change only with
  user approval. Before 0.1, a decision whose revisit condition is met is
  reopened by default.
- Decision files state only what applies now. When the user approves a change,
  update the entry in place with the approval date and remove text that no
  longer applies. Keep every reason, assumption, rejected option and revisit
  condition that still matters. Never change a decision's meaning without user
  approval. Git holds the history.

## General

### Priorities

- Intent: settle conflicts between goals the same way every time, toward an
  authentic i3/sway/Hyprland/COSMIC tiler on hosts that are not their home
  systems.
- Rule: when goals conflict, prefer in this order, weighing the size of each
  cost (a judgement guide, not a strict rule):
  1. Authenticity to the Tier 1 input tilers, consistency between platforms,
     reliability. Where Tier 1 tilers disagree, the
     [reference tiers](decisions.md#reference-tiers) select the reference.
  2. Jank-free behavior, performance, gaming polish.
  3. Configurability, visual UX.
- Yields to: the `absolute` parts of
  [Gaming Compatibility](#gaming-compatibility) (anti-cheat safety,
  performance).
- Example: simplify a feature like the pager before accepting a significant
  performance cost, but do not drop it for a negligible gain.

### Gaming Compatibility

- Intent: playing with the tiler running feels the same as without it, and
  the tiler never puts the user's game accounts at risk
  ([VISION.md](../VISION.md#gaming-and-full-screen-applications)).
- Rule:
  - Fullscreen windows are ordinary workspace members: they switch, hide, show
    and move with their workspace. Unless the user asks, the tiler never tiles
    or resizes a fullscreen window, takes it out of fullscreen, takes focus
    from it, or draws over or under it. These rules depend only on fullscreen
    state, never on what the app is. When a window's fullscreen state is
    unreadable or ambiguous, prefer leaving the window alone. A window known
    not to be fullscreen, including a maximised one, is an ordinary window.
  - With focus-follows-cursor on, moving the pointer onto a window on another
    display counts as the user asking to focus it, even from a fullscreen
    window.
  - Explicit user actions apply to fullscreen windows as workspace members and
    always reach core ([Layering](#layering)), using the same keys without
    special cases beyond these safety rules.
  - Anti-cheat safety: nothing the tiler does to another process may look
    like cheating to anti-cheat systems
    ([mechanism limits](decisions/gaming.md#anti-cheat-mechanism-limits)).
  - Performance: no noticeable performance impact while a game runs,
    demonstrated by measurement.
  - Exception (User 2026-12-24): where a recorded decision follows the host's own check on focus requests, a request the host accepts may switch away from a fullscreen window.
- Yields to: explicit user actions, for placement, focus and fullscreen
  state. Anti-cheat safety and performance are `absolute`.

### Simplicity

- Intent: simple, sensible, unsurprising product behavior and boring, readable,
  maintainable engineering; fewer moving parts mean fewer failure modes,
  especially with uncontrolled host elements.
- Rule:
  - Choose the simplest, least surprising, most readable solution that delivers
    the requirements within our constraints; prefer boring engineering over
    clever machinery.
  - Prefer converging to desired state over tracking individual operations:
    where re-applying is safe, re-apply rather than correlate each attempt.
    Before adding a retained tracking table, predecessor lane or per-operation
    refusal path, prove desired-state convergence cannot handle it and
    document its retirement on every exit path (for example arrival, refusal,
    supersession, follow-send/migration, role change, disconnect and
    binding-less flights), including when the owning flight or job retires
    before the proving receipt, event or observed host state arrives.
  - One mechanism per job and one general rule over special cases: store each
    fact once, give each kind of work one path, extend the existing mechanism
    before adding a parallel one, and record why where a special case remains
    (delete it once a general rule covers it).
  - Add no timeout, expiry, retry cap or other limit unless it solves a
    specific, identified problem or provides tangible value; state that
    reason where the limit is defined.
  - Keep removing: when a design replaces another, remove the replaced
    mechanism in the same change or as a tracked backlog item with an owner
    (never leave it as a shim or fallback; before 0.1, keep no compatibility
    paths), and delete code, guards or recovery paths with no live trigger.
- Yields to: the requirements themselves. Never simplify away authenticity,
  consistency, reliability or the `absolute` parts of
  [Gaming Compatibility](#gaming-compatibility).

### Focus and Return on Investment

- Intent: effort goes where it most advances the goals that serve
  [VISION.md](../VISION.md) (current goals: top of
  [docs/backlog.md](backlog.md)).
- Rule:
  - Prioritise by return toward the current goals: the most goal-advancing or
    risk-reducing progress per unit of effort comes first.
  - Tooling, test harnesses and evidence collection are means, not ends. Size
    them to the decision they inform. When effort outgrows the value, stop
    and choose a simpler route, or drop the work, or accept weaker evidence
    and record it as weaker.
- Yields to: the `absolute` parts of
  [Gaming Compatibility](#gaming-compatibility); never accept weaker evidence
  for anti-cheat safety or performance.

## Product

### Consistency

- Intent: the same action gives the same result on every target platform and
  matches the Tier 1 input tilers; this is a main reason the project exists.
- Rule:
  - Every functional change starts from what the Tier 1 input tilers do. Check
    the [reference outcomes](spec/reference-outcomes.md) first, and add or
    update the relevant rows in the same change. Where the change departs from
    Tier 1, or no Tier 1 tiler has an equivalent, record that and the reason.
  - Share defaults and semantics wherever possible. A behavior difference
    that is a product choice is a user setting with one shared default, never
    a per-platform behavior.
  - A user action is explicit whether it's made through the tiler or the
    desktop's own controls, such as a gesture, shortcut or overview. It should
    have the same result either way. Where the host makes that impossible,
    record the limitation with its reason.
  - Unavoidable host differences are documented, naming the host limitation
    behind each. Parity is proven by shared conformance fixtures
    ([Testing](#testing)). A host difference counts as unavoidable only
    after a binding or mapping that hides it
    ([Layering](#layering)) was considered and rejected, with the reason
    recorded.
  - When fixing a bug or adding user-visible behaviour on one host, check the
    other hosts in the same change. Fix it in shared code, fix the other hosts,
    or add a backlog item.
  - An unfinished feature is not a host limitation. Track each gap in the
    [backlog](backlog.md), and close it or get user approval for it before
    release.
- Yields to: unavoidable host limitations (documented as above) and the
  `absolute` parts of [Gaming Compatibility](#gaming-compatibility).

## Architecture

### Layering

- Intent: one platform-independent model and one decision maker, so policy is
  written once and every platform behaves the same
  ([VISION.md](../VISION.md#one-core)).
- Rule:
  - Core owns the model (screens, workspaces, windows, focus, cursor), the
    policy for every action, and the complete desired world state (including
    presentation geometry). Platforms capture input, promptly report host facts
    and outside changes, converge the host to the latest desired state, and
    draw what core describes; they never decide policy.
  - Core is platform independent and wire-format independent: host differences
    reach core only as platform-neutral capabilities, flags or options, never
    as platform checks (compile-time or runtime host-OS enums), hardcoded
    per-OS tables, OS-specific strings, or platform-specific state, and core
    exchanges typed values while encoding, field names and byte limits belong
    to transport.
  - Core change bar: shared behaviour, policy and presentation geometry belong
    in core or a shared library by default. A workaround for one host's quirk
    enters `tiler-core` or the world contract only after adapter-local handling
    and existing desired-state convergence are shown insufficient. Every
    platform-driven change to `tiler-core` or the world contract generalises
    cleanly across hosts without parallel special-case fields (such as dual
    preimage slots) or asymmetric per-lane refusal shapes, and updates every
    affected codec (`tiler-protocol` and host codecs) and active conformance
    fixture in the same change.
  - Explicit user commands always reach core regardless of window state
    (fullscreen, floating, focus). Input capture may decline a chord only
    for mechanical reasons unrelated to window state (no binding, missing
    permission, secure input); after the reply, a platform refuses only what
    the host cannot carry out and reports it as native state, never as a local
    policy veto.
  - Core publishes complete desired world state, carrying every pending
    one-time effect (such as a focus request) until it settles. A platform
    applying only the latest publication and dropping superseded ones stays
    fully consistent with core, and latest-state convergence is the primary way
    host drift is corrected ([Efficiency](#efficiency)).
  - Core states what is correct in platform-neutral terms (including logical
    workspace backing, membership, visibility, order, focus, and authorized
    moves); each platform owns host-specific mechanics, applies every published
    decision the host allows (undeclared omissions are forbidden; impossible
    ones are declared capabilities or contract-listed exceptions), prefers
    re-pointing native backing and moving contents over creating or destroying
    native structure, and reports what the host actually did.
  - Push shared logic into core (behind platform-neutral capabilities) or a
    shared library so host-coupled code stays thin. Act without a core round
    trip only for contract-listed mechanical safety vetoes or same-turn
    application where a round trip would cause visible jank, performance cost
    or an unsafe effect, never policy.
- Yields to: [Simplicity](#simplicity) and host-native behavior when pushing
  code down; the `absolute` parts of
  [Gaming Compatibility](#gaming-compatibility).
- Contract rules that follow: [decisions: Contract](decisions.md#contract).

### Ordering and Races

- Intent: behavior is correct under any event order the host can produce,
  without guessing from timing.
- Rule:
  - Process every user action, in the order it was made, against the state the
    previous action left. Never refuse, drop or delay one because the desktop
    hasn't caught up with an earlier one. Platforms apply only the latest
    world, and skipping an intermediate world never skips an action.
  - Applying a world never changes what the user asked for. When one of our own
    earlier changes lands late, correct the desktop to the latest world; don't
    treat it as a new user action.
  - Never assume an ordering the host does not guarantee; in particular,
    never assume an event, reply or observation reflects state after a
    request we sent.
  - User intent is resolved against core-retained state at execution, not
    against values sampled earlier, and nothing re-decides it afterwards.
  - Prove freshness and identity causally, never from timing, geometry
    similarity or age. Mint correlation identities only for effects that are
    unsafe to re-apply, such as focus grants and one-time writes.
  - Never add a delay or settle wait for unknown host timing: act on the
    host event or readback that proves the needed state, or document the gap
    and degrade truthfully.
- Yields to: a genuine deadline or recovery bound
  ([Efficiency](#efficiency)).

### Resilience

- Intent: in a host we do not control, the tiler keeps working, keeps the
  desktop usable when it fails, and recovers by itself.
- Rule:
  - Never give up permanently. The only terminal state is a hard failure that
    prevents all functionality (for example, the host's window-management
    interface is missing or access is denied). Every other failure is logged
    and followed by recovery.
  - Host values that differ from what was requested, and windows that change
    themselves at any time (including mid-operation), are normal events:
    tolerate them and converge without surprising the user.
  - Refuse or degrade the narrowest scope (row, command, window, domain),
    never a whole report for one bad row, while unaffected functionality and
    later recovery stay available.
  - When a scope cannot continue, prefer failing open: release it to the host
    so the user keeps a usable desktop (hidden windows shown, held input and
    shortcuts released, recoverable native changes undone). Fail closed only
    where letting go would cause harm, break other system functions or leave a
    worse state, or the platform requires it; decide case by case and state the
    reason where it is implemented. Refusing one uncertain action is not
    failing closed.
  - Recover from open failure: failing open is a safe holding state, not
    permanent abandonment. Actively recover failed windows, scopes or
    components back to normal management once conditions allow, and detect and
    recover orphaned or disrupted state left by prior failures or crashes.
- Yields to: the `absolute` parts of
  [Gaming Compatibility](#gaming-compatibility).

### Efficiency

- Intent: low latency, non-blocking responsiveness and no pointless work,
  across both ordinary desktop use and gaming
  ([VISION.md](../VISION.md#performance-and-responsiveness)).
- Rule:
  - Keep the UI and event loop non-blocking: run slow host IPC and
    window-management calls asynchronously wherever the host allows, so user
    interaction and compositing stay jank-free.
  - Apply only the latest world publication, dropping superseded intermediate
    updates. Treat the published state as one unit of work: compute the
    smallest set of host changes from current host state and issue independent
    mutations together, concurrently wherever the host allows. Where the host
    forces steps into sequence, state the host reason and end each wait on the
    host event that proves the previous step.
  - Prefer events over polling: react to host notifications, wakes and
    signals, so work happens only when something changed. Use a timer only
    for a genuine deadline or where the host offers no event, and state that
    reason where the timer is defined.
  - Don't pause, suspend or wait unless a platform shortcoming would otherwise
    cause a problem or break another principle. Never switch behaviour off in a
    particular state when the general rule can apply. Record each pause or wait
    as an exception in [Pauses and waits](decisions/pauses-and-waits.md): the
    platform shortcoming, what goes wrong without it, and what would let us
    remove it. Keep it as narrow and short as possible, end it on the event
    that proves it's no longer needed, and remove it once it can be.
  - User input is never delayed for batching: a command reaches core as soon
    as it is captured. Debounce only bursts of host events that prove
    nothing yet; once an event proves the state being waited for, act on it
    without waiting out the debounce.
  - Core cost per report stays within a stated latency budget, guarded by a
    regression check; input that has not changed costs little.
- Yields to: authenticity, consistency and reliability
  ([Priorities](#priorities)), except the performance guarantee in
  [Gaming Compatibility](#gaming-compatibility), which is `absolute`.

### Host Integration

- Intent: the best UX the host allows, without breaking when an
  undocumented route changes.
- Rule:
  - Where an undocumented host route is much faster or gives clearly better
    UX than the documented one, prefer it.
  - Keep a documented route as the automatic fallback when the undocumented
    route is unavailable; where no documented route exists, degrade
    truthfully.
  - Where a better approach is blocked only by a missing host interface,
    record what the host would need to expose and the revisit condition
    with the decision, so it can be raised upstream and reopened.
  - Make the route user-configurable where its breakage risk is real, and
    state that risk where the route is defined.
- Yields to: [Simplicity](#simplicity) when the gain is small; the
  `absolute` parts of [Gaming Compatibility](#gaming-compatibility).

## Engineering

### Observability

- Intent: normal logs alone let us reconstruct what happened end to end,
  including why something failed and whether it recovered.
- Rule:
  - Every component logs its decisions and outcomes honestly, never implying
    more certainty than is known.
  - Logging never changes product behavior and never exposes secrets or user
    content.
- Yields to: the performance guarantee in
  [Gaming Compatibility](#gaming-compatibility), which is `absolute`.

### Testing

- Intent: tests catch the failures that happen on real hosts, not on
  idealized ones.
- Rule:
  - Test data looks like real data. Fixtures at host, process and wire
    boundaries are shaped exactly as real producers send them (sentinel
    values, native container types, identifier formats, objects that
    disappear on removal), preferably captured from real runs.
  - Regression tests drive the production entry point that real hosts use
    (reports, commands, adapter events), not internal state seeded by hand or
    internal helpers called directly. Seed state or check source text only
    where the real path cannot run in tests (such as live OS accessibility
    calls), and say why in the test. Bring existing tests into line
    opportunistically.
  - Every adapter passes the same shared contract conformance fixtures.
  - Platform code cites the host ordering guarantees it relies on, and tests
    cover the interleavings that matter, including those only some hosts
    produce.
  - Changes made for latency or jank are measured on a real host before and
    after, with timings taken from host events; small samples are recorded
    as weak evidence.
- Yields to: [Focus and Return on Investment](#focus-and-return-on-investment),
  for how far to take each test.

### Rust and Memory Safety

- Intent: memory safety, maintainability, consistency and reuse in our own
  code, by maximising safe Rust and isolating any unavoidable `unsafe`
  ([VISION.md](../VISION.md#rust-first)).
- Rule:
  - Maximise Rust across our own code, including host-coupled code outside
    core. Use other languages (C++, TypeScript, etc.) only for the thin shim
    a host interface requires (such as the KWin effect, settings module and
    script entry points) or where using Rust would be objectively harmful.
  - Write safe Rust and avoid `unsafe`, in this order of preference:
    1. A design that needs no `unsafe` code at all.
    2. Where `unsafe` is unavoidable (such as OS or FFI boundaries), a
       popular, maintained, battle-hardened external dependency that isolates
       the `unsafe` code behind safe APIs.
    3. Where no such dependency fits, an absolutely minimal module in this
       repository exposed through safe APIs, kept as small as possible as an
       explicit, reviewed exception.
  - Required C++ uses RAII (Qt parent ownership where Qt requires it), never
    owning raw pointers, and its tests run under AddressSanitizer and
    UndefinedBehaviorSanitizer in CI.
- Yields to: nothing beyond Rust option 3 and the host-required or
  objectively-harmful-to-Rust exceptions above. Enforced by the workspace
  `unsafe_code = "forbid"` lint and an allowlist test
  ([guardrail](decisions.md#rust-unsafe-guardrail)).

### File Size

- Intent: each source file can be read and reviewed in one pass.
- Rule:
  - Soft cap: about 1,500 lines per production source file and about 3,000
    lines per test file.
  - The cap is a trigger to split by responsibility, not a hard limit;
    exceed it only when splitting would make the code harder to follow.
  - In `tiler-core`, treat the 1,500-line production cap as an active split
    trigger: do not add a new feature or settlement lane to a `tiler-core`
    module already over ~2,000 production lines without first splitting or
    simplifying its responsibilities.
  - Not enforced by tooling; split existing overruns opportunistically or via
    tracked backlog work.
- Yields to: [Focus and Return on Investment](#focus-and-return-on-investment),
  for when a split pays for itself.
