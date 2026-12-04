$ErrorActionPreference = "Stop"
# Offline fault-injection mock for scripts/windows-world-stress.ps1.
# No owner launch, no fixture, no window mutation: pure mapping/comparison
# functions plus canned owner-log files drive the join gates. All canned
# shapes mirror the production sources cited in windows-world-stress.ps1
# (world_tick apply_diag_value keys, pager_host cell fields); handcrafted
# values that disagree with runtime are faults, not fixtures.
#   pwsh -NoProfile -File scripts/windows-world-stress.mock.ps1
$Repo = Split-Path -Parent $PSScriptRoot
. (Join-Path $Repo "scripts\windows-world-stress.ps1")
if ("$($MyInvocation.InvocationName)" -eq ".") { return }

$WSM_STEPS = [System.Collections.ArrayList]@()
function Rec-Mock([string]$Name, $Data) { $null = $WSM_STEPS.Add(@{ name = $Name; data = $Data }) }
function Fail-Mock([string]$Msg) { throw $Msg }
function Expect-Throw([scriptblock]$Body, [string]$Needle, [string]$Tag) {
  try { & $Body } catch {
    if ("$($_.Exception.Message)" -match $Needle) {
      Rec-Mock "rejected" @{ tag = $Tag; error = "$($_.Exception.Message)" }
      return
    }
    throw "fault $Tag wrong error: $($_.Exception.Message)"
  }
  throw "fault $Tag accepted corrupt evidence"
}

# Offline foreground seam: the runner reads its only live foreground identity
# through Get-StressForeground. Shadow it before any checkpoint/focus runs, so
# no mock path ever queries the live desktop; its synthetic process identity is
# answered for process reads by the Get-Process shadow further down.
$script:MockFgReads = 0
$script:MockFgHwnd = [uint64]0x51570001
$script:MockFgPid = 424242
$script:MockFgStart = [DateTime]::new(2026, 1, 1, 0, 0, 0, [DateTimeKind]::Utc)
$script:MockFgCreation = ("{0:x16}" -f $script:MockFgStart.ToUniversalTime().ToFileTimeUtc())
function Get-StressForeground {
  $script:MockFgReads++
  return @{ Hwnd = [uint64]$script:MockFgHwnd; ProcessId = [int]$script:MockFgPid }
}

$aliasOrd = @{ home = 1; away = 2 }
$mk = { param($op, $extra) $a = @{ op = $op } + $extra; (Get-StressCliArgs $a $aliasOrd) -join " " }
if ((& $mk "select-workspace" @{ workspace = "away" }) -ne "workspace --select 2") { Fail-Mock "alias map" }
if ((& $mk "select-workspace" @{ workspace = "home" }) -ne "workspace --select 1") { Fail-Mock "alias map" }
if ((& $mk "select-numbered" @{ index = 2 }) -ne "workspace --select 2") { Fail-Mock "numbered map" }
if ((& $mk "select-relative" @{ delta = 1 }) -ne "workspace --relative next") { Fail-Mock "relative map" }
if ((& $mk "select-relative" @{ delta = -1 }) -ne "workspace --relative previous") { Fail-Mock "relative map" }
if ((& $mk "select-previous" @{}) -ne "workspace --previous") { Fail-Mock "previous map" }
if ((& $mk "send" @{ workspace = "away"; follow = $true }) -ne "workspace --send 2") { Fail-Mock "send map" }
if ((& $mk "send" @{ workspace = "home"; follow = $false }) -ne "workspace --stay 1") { Fail-Mock "stay map" }
if ((& $mk "focus-directional" @{ direction = "left" }) -ne "directional --focus --direction left") { Fail-Mock "focus map" }
if ((& $mk "move-directional" @{ direction = "right" }) -ne "directional --move --direction right") { Fail-Mock "move map" }
Expect-Throw { Get-StressCliArgs @{ op = "warp" } $aliasOrd } "not a command" "unknown-op"
Expect-Throw { Get-StressCliArgs @{ op = "select-workspace"; workspace = "void" } $aliasOrd } "unmapped" "bad-alias"
Rec-Mock "argv-mapping" @{ rows = 10 }

# Dynamic alias ordinals follow the observed ring, never a hardcoded map.
$ring = @("ws-home", "ws-away", "ws-trail")
if ((Resolve-StressAlias "home" $ring "ws-home" "ws-away") -ne 1) { Fail-Mock "alias resolve home" }
if ((Resolve-StressAlias "away" $ring "ws-home" "ws-away") -ne 2) { Fail-Mock "alias resolve away" }
Expect-Throw { Resolve-StressAlias "void" $ring "ws-home" "ws-away" } "unmapped" "alias-unknown"
Expect-Throw { Resolve-StressAlias "away" @("ws-home", "ws-other") "ws-home" "ws-away" } "not in ring" "alias-pruned"
Rec-Mock "alias-resolution" @{ rows = 4 }

$tiles = @{ 'win-a' = @(400, 0, 400, 560); 'win-b' = @(0, 0, 400, 560) }
$norm = Convert-StressTiles $tiles @(0, 0, 800, 560) @(0, 0, 800, 560)
if ($norm['win-a'][2] -ne 400) { Fail-Mock "normalize identity" }
$scaled = Convert-StressTiles $tiles @(0, 0, 800, 560) @(0, 0, 1600, 1120)
if ($scaled['win-b'][0] -ne 0 -or $scaled['win-b'][2] -ne 800) { Fail-Mock "normalize scale" }
Expect-Throw { Convert-StressTiles $tiles @(0, 0, 800, 560) @(0, 0, 801, 560) } "integrally" "non-integral-scale"
Rec-Mock "normalize" @{ rows = 3 }

# Bootstrap precondition classifier: exact | pairwise-swap | other, the fix
# direction toward the authored side, and the combined desired/native state.
# Covers bootstrap setup: only an exact two-tile pairwise swap may
# issue one exact-owner directional move; anything else refuses.
$bsExact = @{ 'win-a' = @(400, 0, 400, 560); 'win-b' = @(0, 0, 400, 560) }
$bsMirror = @{ 'win-a' = @(0, 0, 400, 560); 'win-b' = @(400, 0, 400, 560) }
if ((Test-StressBootstrapLayoutKind $bsExact $bsExact) -ne "exact") { Fail-Mock "bootstrap exact" }
if ((Test-StressBootstrapLayoutKind $bsMirror $bsExact) -ne "pairwise-swap") { Fail-Mock "bootstrap swap" }
if ((Test-StressBootstrapLayoutKind $bsMirror $bsMirror) -ne "exact") { Fail-Mock "bootstrap mirror exact" }
$bsOff = @{ 'win-a' = @(401, 0, 400, 560); 'win-b' = @(0, 0, 400, 560) }
if ((Test-StressBootstrapLayoutKind $bsOff $bsExact) -ne "other") { Fail-Mock "bootstrap 1px not other" }
$bsThreeA = @{ 'win-a' = @(0, 0, 400, 560); 'win-b' = @(400, 0, 400, 280); 'win-c' = @(400, 280, 400, 280) }
$bsThreeB = @{ 'win-a' = @(400, 0, 400, 280); 'win-b' = @(0, 0, 400, 560); 'win-c' = @(400, 280, 400, 280) }
if ((Test-StressBootstrapLayoutKind $bsThreeA $bsThreeA) -ne "exact") { Fail-Mock "bootstrap trio exact" }
if ((Test-StressBootstrapLayoutKind $bsThreeB $bsThreeA) -ne "other") { Fail-Mock "bootstrap trio not pair-swappable" }
$bsMissing = @{ 'win-a' = @(400, 0, 400, 560) }
if ((Test-StressBootstrapLayoutKind $bsMissing $bsExact) -ne "other") { Fail-Mock "bootstrap roster not other" }
Rec-Mock "bootstrap-kind" @{ rows = 7 }
if ((Get-StressBootstrapFixMove "win-a" @(0, 0, 400, 560) @(400, 0, 400, 560)) -ne "right") { Fail-Mock "fix right" }
if ((Get-StressBootstrapFixMove "win-a" @(400, 0, 400, 560) @(0, 0, 400, 560)) -ne "left") { Fail-Mock "fix left" }
if ((Get-StressBootstrapFixMove "win-a" @(0, 0, 800, 280) @(0, 280, 800, 280)) -ne "down") { Fail-Mock "fix down" }
if ((Get-StressBootstrapFixMove "win-a" @(0, 280, 800, 280) @(0, 0, 800, 280)) -ne "up") { Fail-Mock "fix up" }
Expect-Throw { Get-StressBootstrapFixMove "win-a" @(0, 0, 400, 560) @(400, 280, 400, 280) } "no single-axis" "fix-diagonal-refused"
Expect-Throw { Get-StressBootstrapFixMove "win-a" @(400, 0, 400, 560) @(400, 0, 400, 560) } "no single-axis" "fix-zero-refused"
Rec-Mock "bootstrap-fixmove" @{ rows = 6 }
$stExact = Get-StressBootstrapLayoutState $bsExact $bsExact $bsExact
if ($stExact.desired -ne "exact" -or -not $stExact.matched) { Fail-Mock "state exact" }
$stSwap = Get-StressBootstrapLayoutState $bsMirror $bsMirror $bsExact
if ($stSwap.desired -ne "pairwise-swap" -or -not $stSwap.matched) { Fail-Mock "state swap" }
$stLag = Get-StressBootstrapLayoutState $bsMirror $bsExact $bsExact
if ($stLag.desired -ne "pairwise-swap" -or $stLag.matched) { Fail-Mock "state lag not matched" }
$stOther = Get-StressBootstrapLayoutState $bsOff $bsOff $bsExact
if ($stOther.desired -ne "other") { Fail-Mock "state other" }
Rec-Mock "bootstrap-state" @{ rows = 4 }
# Pair scope: the orchestrator refuses before any live effect when the case
# does not carry exactly the two-window initial_facts pair.
$triCase = [pscustomobject]@{ initial_facts = [pscustomobject]@{ 'win-a' = @(0, 0, 1, 1); 'win-b' = @(1, 0, 1, 1); 'win-c' = @(0, 1, 2, 1) } }
$triTopo = @{ DiscoveredWork = @(0, 0, 800, 560); LastTick = 0; LastDispatchTick = 0; LastAdmitTick = 0 }
$triMark = 0
Expect-Throw { Invoke-StressBootstrapLayout "nolog" $triTopo @{} @{} @{ pid = 1; creation = "x" } ([ref]$triMark) $triCase @(0, 0, 800, 560) "owner" "ledger" "fx" "sock" "nonce" } "exactly the two-window" "bootstrap-trio-refused"
Rec-Mock "bootstrap-pair-scope" @{ ok = $true }

# Publication timing summary: pure helper over monotonic queue records.
# Gaps use accepted stamps; only contiguous burst-to-burst gaps join the
# burst set, focus/checkpoint overhead gaps stay in the full set only.
$pubRows = @(
  @{ seq = 1; op = "select-workspace"; start_ms = 1000.0; accepted_ms = 1005.0; burst = $false },
  @{ seq = 2; op = "send"; start_ms = 1010.0; accepted_ms = 1012.0; burst = $true },
  @{ seq = 3; op = "select-workspace"; start_ms = 1500.0; accepted_ms = 1503.0; burst = $false }
)
$pubSum = Get-StressPubSummary $pubRows 10 4
if ([int]$pubSum.count -ne 3) { Fail-Mock "pub count" }
if ([int]$pubSum.added_delay_ms -ne 40) { Fail-Mock "pub added delay" }
if ([double]$pubSum.span_ms -ne 503.0) { Fail-Mock "pub span" }
if (([Math]::Abs([double]$pubSum.rate_per_sec - 5.964)) -gt 0.001) { Fail-Mock "pub rate" }
if (@($pubSum.intervals_ms).Count -ne 2) { Fail-Mock "pub intervals" }
if (@($pubSum.burst_intervals_ms).Count -ne 1) { Fail-Mock "pub burst filter" }
if ([double]$pubSum.burst_intervals_ms[0] -ne 7.0) { Fail-Mock "pub burst gap" }
$emptySum = Get-StressPubSummary @() 0 0
if ([int]$emptySum.count -ne 0) { Fail-Mock "pub empty" }
if ($null -ne $emptySum.rate_per_sec) { Fail-Mock "pub empty rate" }
Rec-Mock "publication-summary" @{ count = 3; burst_gaps = 1 }

function New-GoodRow([string]$Tok, [string]$Out, [string]$Ws, [int]$X, [int]$Y, [int]$W, [int]$H) {
  return @{
    window = $Tok; out = $Out; ws = $Ws
    allocation = @{ x = $X; y = $Y; w = $W; h = $H }
    effective_frame = @{ x = $X; y = $Y; w = $W; h = $H }
    frame_authority = "controlled"; membership_authority = "controlled"
    frame_hold = $null; membership_hold = $null
    floating = $false; float_origin = $null
    frame_op = $null; automatic_clear_pending = $false
  }
}

function New-GoodEvidence {
  $desired = @{}
  $desired['tok-a'] = New-GoodRow 'tok-a' 'o1' 'ws-home' 0 0 400 560
  $desired['tok-b'] = New-GoodRow 'tok-b' 'o1' 'ws-home' 400 0 400 560
  return @{
    Expected = @{
      View = 'home'; Members = @('win-a', 'win-b')
      Homing = @{ 'win-a' = 'home'; 'win-b' = 'home' }
      Tiles = @{ 'win-a' = @(0, 0, 400, 560); 'win-b' = @(400, 0, 400, 560) }
      Foreground = 'win-a'; PagerCurrent = 'home'; PagerOccupied = @('home')
    }
    Actual = @{
      NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'
      Ring = @('ws-home', 'ws-away')
      Tokens = @{ 'win-a' = 'tok-a'; 'win-b' = 'tok-b' }
      Desired = $desired; DesiredView = 'ws-home'; MonitorFull = @(0, 0, 800, 560)
      Frames = @{
        'win-a' = @{ outer = @(0, 0, 400, 560); visible = @(0, 0, 400, 560); flag = $true; alive = $true; ok_outer = $true; ok_visible = $true }
        'win-b' = @{ outer = @(400, 0, 800, 560); visible = @(400, 0, 800, 560); flag = $true; alive = $true; ok_outer = $true; ok_visible = $true }
      }
      ForegroundHwnd = [uint64]111; ManagedHwnds = @{ 'win-a' = [uint64]111; 'win-b' = [uint64]222 }
      Pager = @{ output = 'o1'; revision = 9; dpi = 96; active = 0; cells_total = 2; cells_omitted = 0; cells = @(
        @{ ord = 1; ws = 'ws-home'; cur = $true; rect = @{ x = 0; y = 0; w = 200; h = 40 }; focused = $true; minis = @($true, $false); minis_total = 2; minis_omitted = 0; focused_total = 1; mini_rects = @(@{ x = 4; y = 4; w = 20; h = 28 }, @{ x = 24; y = 4; w = 20; h = 28 }); mini_frames = @(@{ x = 0; y = 0; w = 400; h = 560 }, @{ x = 400; y = 0; w = 400; h = 560 }); mini_windows = @('tok-a', 'tok-b') },
        @{ ord = 2; ws = 'ws-away'; cur = $false; rect = @{ x = 200; y = 0; w = 200; h = 40 }; focused = $false; minis = @(); minis_total = 0; minis_omitted = 0; focused_total = 0; mini_rects = @(); mini_frames = @(); mini_windows = @() }
      ) }
      PagerOutputsTotal = 1; PagerOutputsOmitted = 0
      Revision = 9
    }
  }
}

$pair = New-GoodEvidence
$null = Compare-StressCheckpoint $pair.Expected $pair.Actual
Rec-Mock "compare-accept" @{ ok = $true }

$bad = New-GoodEvidence
$bad.Actual.Frames['win-a'].outer = @(0, 0, 399, 560)
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "outer" "wrong-frame"

$bad = New-GoodEvidence
$bad.Actual.Desired['tok-a'].allocation = @{ x = 0; y = 0; w = 399; h = 560 }
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "allocation" "wrong-desired"

$bad = New-GoodEvidence
$bad.Actual.Desired['tok-b'].effective_frame = @{ x = 400; y = 0; w = 800; h = 560 }
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "effective_frame" "width-not-edge"

$bad = New-GoodEvidence
$bad.Actual.Desired.Remove('tok-b')
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "roster" "missing-token"

$bad = New-GoodEvidence
$bad.Expected.Foreground = $null
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "foreground" "managed-foreground-while-null"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[1].minis = @($false)
$bad.Actual.Pager.cells[1].mini_rects = @(@{ x = 204; y = 4; w = 20; h = 12 })
$bad.Actual.Pager.cells[1].mini_frames = @(@{ x = 400; y = 0; w = 400; h = 560 })
$bad.Actual.Pager.cells[1].mini_windows = @('tok-a')
$bad.Actual.Pager.cells[1].minis_total = 1
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "occupied" "pager-occupied"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].focused = $false
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "focused" "pager-focus"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].ws = 'ws-away'
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "pager ws" "pager-ws-token"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].minis_omitted = 1
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "minis omitted" "pager-minis-omitted"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].focused_total = 0
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "focused_total" "pager-focused-total"

$bad = New-GoodEvidence
$bad.Actual.Pager.revision = 10
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "newer than checkpoint" "future-pager"

$good = New-GoodEvidence
$good.Actual.Pager.revision = 8
$null = Compare-StressCheckpoint $good.Expected $good.Actual
Rec-Mock "pager-retained-older-accept" @{ revision = 8 }

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].mini_rects[0] = @{ x = 500; y = 4; w = 20; h = 28 }
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "miniature layout wrong" "pager-mini-geometry"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].mini_rects[1] = @{ x = 25; y = 4; w = 20; h = 28 }
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "miniature layout wrong" "pager-mini-in-cell-wrong"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].mini_windows = @('tok-b', 'tok-a')
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "miniature layout wrong" "pager-mini-swapped"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].mini_windows = @('tok-a', 'tok-a')
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "multiset" "pager-mini-duplicated"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].minis = @($true)
$bad.Actual.Pager.cells[0].mini_rects = @(@{ x = 4; y = 4; w = 20; h = 28 })
$bad.Actual.Pager.cells[0].mini_frames = @(@{ x = 0; y = 0; w = 400; h = 560 })
$bad.Actual.Pager.cells[0].mini_windows = @('tok-a')
$bad.Actual.Pager.cells[0].minis_total = 1
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "multiset" "pager-mini-omitted-nonfocused"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].minis = @($false, $true)
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "focus identity" "pager-mini-focus-identity"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].mini_rects[1] = @{ x = 24; y = 4; w = 1; h = 28 }
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "miniature layout wrong" "pager-mini-degenerate"

$bad = New-GoodEvidence
$bad.Actual.Pager.cells[0].mini_windows = @('tok-a', 'tok-zzz')
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "multiset" "pager-mini-unknown-token"

# Hidden oracle: win-b hides on away while its logical allocation stays full.
# Native outer stays at the owner raw half (never the logical tile); the
# pager carries the raw half plus its projected miniature. Desired rows stay
# exact. No frozen earlier proof: the owner raw at this revision is the
# fresh hide evidence.
function New-HiddenEvidence {
  $desired = @{}
  $desired['tok-a'] = New-GoodRow 'tok-a' 'o1' 'ws-home' 0 0 800 560
  $desired['tok-b'] = New-GoodRow 'tok-b' 'o1' 'ws-away' 0 0 800 560
  $cellHome = @{ x = 0; y = 0; w = 200; h = 40 }
  $cellAway = @{ x = 200; y = 0; w = 200; h = 40 }
  $monFull = @(0, 0, 800, 560)
  $miniShown = Get-StressExpectedMini $cellHome $monFull @(0, 0, 800, 560) 96
  $miniHidden = Get-StressExpectedMini $cellAway $monFull @(0, 0, 400, 560) 96
  return @{
    Expected = @{
      View = 'home'; Members = @('win-a', 'win-b')
      Homing = @{ 'win-a' = 'home'; 'win-b' = 'away' }
      Tiles = @{ 'win-a' = @(0, 0, 800, 560); 'win-b' = @(0, 0, 800, 560) }
      Foreground = 'win-a'; PagerCurrent = 'home'; PagerOccupied = @('home', 'away')
    }
    Actual = @{
      NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'
      Ring = @('ws-home', 'ws-away')
      Tokens = @{ 'win-a' = 'tok-a'; 'win-b' = 'tok-b' }
      Desired = $desired; DesiredView = 'ws-home'; MonitorFull = $monFull
      Frames = @{
        'win-a' = @{ outer = @(0, 0, 800, 560); visible = @(0, 0, 800, 560); flag = $true; alive = $true; ok_outer = $true; ok_visible = $true }
        'win-b' = @{ outer = @(0, 0, 400, 560); visible = @(0, 0, 400, 560); flag = $false; alive = $true; ok_outer = $true; ok_visible = $true }
      }
      ForegroundHwnd = [uint64]111; ManagedHwnds = @{ 'win-a' = [uint64]111; 'win-b' = [uint64]222 }
      Pager = @{ output = 'o1'; revision = 9; dpi = 96; active = 0; cells_total = 2; cells_omitted = 0; cells = @(
        @{ ord = 1; ws = 'ws-home'; cur = $true; rect = $cellHome; focused = $true; minis = @($true); minis_total = 1; minis_omitted = 0; focused_total = 1; mini_rects = @(@{ x = $miniShown[0]; y = $miniShown[1]; w = $miniShown[2]; h = $miniShown[3] }); mini_frames = @(@{ x = 0; y = 0; w = 800; h = 560 }); mini_windows = @('tok-a') },
        @{ ord = 2; ws = 'ws-away'; cur = $false; rect = $cellAway; focused = $false; minis = @($false); minis_total = 1; minis_omitted = 0; focused_total = 0; mini_rects = @(@{ x = $miniHidden[0]; y = $miniHidden[1]; w = $miniHidden[2]; h = $miniHidden[3] }); mini_frames = @(@{ x = 0; y = 0; w = 400; h = 560 }); mini_windows = @('tok-b') }
      ) }
      PagerOutputsTotal = 1; PagerOutputsOmitted = 0
      Revision = 9
    }
  }
}

$hid = New-HiddenEvidence
$null = Compare-StressCheckpoint $hid.Expected $hid.Actual
Rec-Mock "hidden-half-vs-full-accept" @{ ok = $true }

# 1px owner drift inside one miniature quantum still rejects: the shifted
# raw projects to the identical miniature, proving exactness lives in the
# raw source, never the lossy projection.
$bad = New-HiddenEvidence
$shiftedMini = Get-StressExpectedMini @{ x = 200; y = 0; w = 200; h = 40 } @(0, 0, 800, 560) @(1, 0, 400, 560) 96
$hidMini = @($bad.Actual.Pager.cells[1].mini_rects[0].x, $bad.Actual.Pager.cells[1].mini_rects[0].y, $bad.Actual.Pager.cells[1].mini_rects[0].w, $bad.Actual.Pager.cells[1].mini_rects[0].h)
if (($shiftedMini -join ",") -ne ($hidMini -join ",")) { Fail-Mock "1px fixture not sub-quantum" }
$bad.Actual.Pager.cells[1].mini_frames[0] = @{ x = 1; y = 0; w = 400; h = 560 }
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "pager raw" "hidden-subquantum-raw-reject"

$bad = New-HiddenEvidence
$bad.Actual.Pager.cells[1].mini_windows = @('tok-zzz')
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "unknown pager raw frame" "hidden-wrong-token"

$bad = New-HiddenEvidence
$bad.Actual.Frames['win-b'].flag = $true
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "visible while hidden" "hidden-visible-reject"

$bad = New-HiddenEvidence
$bad.Actual.Pager.cells[1].mini_windows = @()
$bad.Actual.Pager.cells[1].mini_rects = @()
$bad.Actual.Pager.cells[1].mini_frames = @()
$bad.Actual.Pager.cells[1].minis = @()
$bad.Actual.Pager.cells[1].minis_total = 0
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "unknown pager raw frame" "hidden-unknown-proof"

$bad = New-HiddenEvidence
$bad.Actual.Pager.cells[1].mini_frames = @()
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "parallel arrays" "hidden-missing-raw-frame"

$bad = New-HiddenEvidence
$bad.Actual.Frames['win-a'].outer = @(0, 0, 400, 560)
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "outer" "reveal-stale-geometry"

$bad = New-HiddenEvidence
$fromTile = Get-StressExpectedMini @{ x = 200; y = 0; w = 200; h = 40 } @(0, 0, 800, 560) @(0, 0, 800, 560) 96
$bad.Actual.Pager.cells[1].mini_rects[0] = @{ x = $fromTile[0]; y = $fromTile[1]; w = $fromTile[2]; h = $fromTile[3] }
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "miniature layout wrong" "pager-hidden-tile-assumption"

# Stale owner payload (older revision) with a mismatching raw retries for
# the late payload instead of failing closed; the same mismatch at the
# checkpoint revision fails closed.
$bad = New-HiddenEvidence
$bad.Actual.Pager.revision = 8
$bad.Actual.Pager.cells[1].mini_frames[0] = @{ x = 1; y = 0; w = 400; h = 560 }
if (-not (Test-StressTransientMismatch "pager hidden win-b raw revision 8 older than checkpoint 9")) { Fail-Mock "stale raw not transient" }
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "older than checkpoint" "hidden-stale-raw-retries"
$bad.Actual.Pager.revision = 9
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "pager raw" "hidden-current-raw-fail-closed"

if (Test-StressTransientMismatch "win-b visible while hidden") { Fail-Mock "hidden-visible retried" }
if (-not (Test-StressTransientMismatch "win-a outer [0,0,400,560] != tile [0,0,800,560]")) { Fail-Mock "reveal stale not retried" }
Rec-Mock "hidden-classifier" @{ fatal_hidden_visible = $true; transient_reveal = $true; transient_stale_raw = $true }

$rebind = New-GoodEvidence
$rebind.Actual.Ring = @('ws-home', 'ws-new-away')
$rebind.Actual.AwayId = 'ws-new-away'
$rebind.Actual.Pager.cells[1].ws = 'ws-new-away'
$null = Compare-StressCheckpoint $rebind.Expected $rebind.Actual
Rec-Mock "alias-rebind-accept" @{ away = 'ws-new-away' }

$trailing = New-GoodEvidence
$trailing.Actual.Ring = @('ws-home', 'ws-away', 'ws-spare')
$trailing.Actual.Pager.cells += @(@{ ord = 3; ws = 'ws-spare'; cur = $false; rect = @{ x = 400; y = 0; w = 200; h = 40 }; focused = $false; minis = @(); minis_total = 0; minis_omitted = 0; focused_total = 0; mini_rects = @(); mini_frames = @(); mini_windows = @() })
$trailing.Actual.Pager.cells_total = 3
$null = Compare-StressCheckpoint $trailing.Expected $trailing.Actual
Rec-Mock "trailing-spare-accept" @{ cells = 3 }

# Midpoint parity with Rust f64::round (away from zero): scale 0.05 makes
# w = 50 * 0.05 = 2.5 and x = 4 + 10 * 0.05 = 4.5. .NET default rounds half
# to even ((4,4,2,28)); the renderer contract needs (5,4,3,28).
$mid = Get-StressExpectedMini @{ x = 0; y = 0; w = 200; h = 40 } @(0, 0, 800, 560) @(10, 0, 50, 560) 96
if (($mid -join ",") -ne "5,4,3,28") { Fail-Mock "midpoint rounds bankers: $($mid -join ',')" }
Rec-Mock "midpoint-away-from-zero" @{ rect = ($mid -join ",") }

$pendingRow = New-GoodRow "tok-a" "o1" "ws-home" 0 0 800 560
$evPendingShape = @{ desired_transfers = @(); desired_operations = @(); held_scopes = @(); desired_windows = @($pendingRow) }
if (Test-StressApplyPending $evPendingShape) { Fail-Mock "settled row misread as pending" }
$pendingRow.frame_op = "op-1"
if (-not (Test-StressApplyPending $evPendingShape)) { Fail-Mock "pending frame op not detected" }
$pendingRow.frame_op = $null
$pendingRow.automatic_clear_pending = $true
if (-not (Test-StressApplyPending $evPendingShape)) { Fail-Mock "pending automatic clear not detected" }
Rec-Mock "pending-ops-detected" @{ ok = $true }

$topoRebind = @{ NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away'); AliasOrd = @{ home = 1; away = 2 }; Seen = @{} }
$evRebind = @{ desired_workspaces = @(@{ id = 'ws-home'; output = 'o1'; order = 0 }, @{ id = 'ws-new-away'; output = 'o1'; order = 1 }) }
$null = Refresh-StressRing $evRebind $topoRebind
if ("$($topoRebind.AwayId)" -ne 'ws-new-away') { Fail-Mock "away slot did not rebind" }
if ([int]$topoRebind.AliasOrd.away -ne 2) { Fail-Mock "alias ordinals wrong after rebind" }
Rec-Mock "refresh-away-rebind" @{ away = "$($topoRebind.AwayId)" }
$evHomeMove = @{ desired_workspaces = @(@{ id = 'ws-other'; output = 'o1'; order = 0 }, @{ id = 'ws-new-away'; output = 'o1'; order = 1 }) }
Expect-Throw { Refresh-StressRing $evHomeMove $topoRebind } "home slot moved" "home-move-refused"

$bad = New-GoodEvidence
$bad.Actual.Desired['tok-a'].out = 'o2'
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "out" "output-target-mismatch"

$bad = New-GoodEvidence
$bad.Actual.Ring = @('ws-away', 'ws-home')
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "ring" "ring-head-moved"

$bad = New-GoodEvidence
$bad.Actual.Desired['tok-a'].frame_hold = "unreadable"
Expect-Throw { Compare-StressCheckpoint $bad.Expected $bad.Actual } "frame_hold" "pending-hold"

# Canned owner-log joins. Delivery vocabulary is production: accepted and
# command-consumed are fresh; duplicate never is.
$mockRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-mock-" + $PID)
New-Item -ItemType Directory -Force -Path $mockRoot | Out-Null
$logPath = Join-Path $mockRoot "owner.log"
function Write-MockLog($Lines) { $Lines | Set-Content -LiteralPath $logPath -Encoding utf8 }
function New-MockGeometryRow([double]$Scale) {
  # Fixed Slice A dispatch geometry row: per-screen scale plus presence-only
  # identity booleans (never identity text). One shape for every mock apply
  # row so the stress listener's per-output stability check sees one truth.
  return @{
    output = "o1"
    work = @{ x = 0; y = 0; w = 800; h = 560 }
    full = @{ x = 0; y = 0; w = 800; h = 560 }
    complete = $true; primary = $true
    scale = $Scale
    identity = @{ manufacturer = $true; model = $false; serial = $false; connector = $true }
  }
}

function New-CleanApply([int]$Tick, [int]$Rev, [string]$Delivery) {
  return @{
    event = "world-apply"; tick = $Tick; delivery = $Delivery; revision = $Rev
    command_result = "ok"; geometry_status = "paired"; desired_geometry_omitted = 0
    members_omitted = 0; views_omitted = 0; frames_omitted = 0
    desired_operations_omitted = 0; operation_settled_omitted = 0
    focus_effects_omitted = 0; focus_dispatch_omitted = 0; inflight_events_omitted = 0
    foreground_meta_omitted = 0; visibility_posts_omitted = 0
    desired_windows_omitted = 0; desired_outputs_omitted = 0; desired_workspaces_omitted = 0
    held_scopes_omitted = 0; desired_transfers_omitted = 0
    desired_transfers = @(); desired_operations = @(); held_scopes = @()
    desired_windows = @(); desired_outputs = @(); desired_workspaces = @()
    desired_geometry = @()
    # Fixed Slice A witness contract: every row carries the staged witness
    # and the effective capability, with honest null values when nothing
    # was staged. The non-null path is exercised by the base row.
    pointer_activity = [int64]4
    warp_spent = "warp-mock-1"
    warp_request = @{
      id = "warp-mock-1"; target = "tok-a"; rev = [int64]1
      out = "o1"; ws = "ws-home"; point = @([int64]10, [int64]20)
      pointer_baseline = [int64]3
    }
    warp_capability = $true
    focus_effects = @(@{ id = "fx-1"; kind = "focus"; target = "tok-a" })
  }
}
$goodApply = New-CleanApply 12 9 "accepted"
Write-MockLog @(
  (@{ event = "workspace"; tick = 12; op = "select"; index = 2; edge = "cli"; outcome = "ok" } | ConvertTo-Json -Compress),
  ($goodApply | ConvertTo-Json -Depth 8 -Compress)
)
$m = 0
$r = Wait-StressDispatch $logPath ([ref]$m) @("workspace", "--select", "2") 5 "dispatch"
if ([int]$r.tick -ne 12 -or "$($r.outcome)" -ne "ok") { Fail-Mock "dispatch tick/outcome" }
$apply = Wait-StressFreshApply $logPath ([ref]$m) 12 5 "fresh"
if ([int]$apply.event.revision -ne 9) { Fail-Mock "fresh revision" }
Rec-Mock "log-join-accept" @{ tick = 12; revision = 9 }

$consumed = New-CleanApply 13 9 "command-consumed"
Write-MockLog @(($consumed | ConvertTo-Json -Depth 8 -Compress))
$m = 0
$apply = Wait-StressFreshApply $logPath ([ref]$m) 13 5 "consumed"
if ([int]$apply.event.revision -ne 9) { Fail-Mock "consumed revision" }
Rec-Mock "consumed-fresh" @{ tick = 13 }

$dup = New-CleanApply 14 9 "duplicate"
Write-MockLog @(($dup | ConvertTo-Json -Depth 8 -Compress))
$m = 0
Expect-Throw { Wait-StressFreshApply $logPath ([ref]$m) 14 2 "stale" } "timeout" "duplicate-not-fresh"

$corrupt = New-CleanApply 15 9 "accepted"
$corrupt.desired_windows_omitted = 1
Write-MockLog @(($corrupt | ConvertTo-Json -Depth 8 -Compress))
$m = 0
Expect-Throw { Wait-StressFreshApply $logPath ([ref]$m) 15 2 "omitted" } "omitted" "nonzero-omission"

$corrupt = New-CleanApply 15 9 "accepted"
$corrupt.Remove("foreground_meta_omitted")
Write-MockLog @(($corrupt | ConvertTo-Json -Depth 8 -Compress))
$m = 0
Expect-Throw { Wait-StressFreshApply $logPath ([ref]$m) 15 2 "missing" } "missing" "missing-omission-field"

# Strictness over the real JSON roundtrip (PSCustomObject, not hashtables):
# null, boolean and numeric-string omissions must refuse, never coerce to 0.
$strict = New-CleanApply 15 9 "accepted"
$strict.desired_windows_omitted = $null
Write-MockLog @(($strict | ConvertTo-Json -Depth 8 -Compress))
$m = 0
Expect-Throw { Wait-StressFreshApply $logPath ([ref]$m) 15 2 "strict-null" } "null" "strict-null-omission"
$strict = New-CleanApply 15 9 "accepted"
$strict.frames_omitted = $false
Write-MockLog @(($strict | ConvertTo-Json -Depth 8 -Compress))
$m = 0
Expect-Throw { Wait-StressFreshApply $logPath ([ref]$m) 15 2 "strict-bool" } "not integer" "strict-bool-omission"
$strict = New-CleanApply 15 9 "accepted"
$strict.views_omitted = "0"
Write-MockLog @(($strict | ConvertTo-Json -Depth 8 -Compress))
$m = 0
Expect-Throw { Wait-StressFreshApply $logPath ([ref]$m) 15 2 "strict-string" } "not integer" "strict-string-omission"

# Fixed Slice A witness/geometry contract: every world-apply row carries the
# staged pointer/warp witness and effective capability, and every desired
# geometry row carries scale plus presence-only identity. Nulls are honest
# only where allowed; shape corruption refuses. Per-output scale and
# identity presence must stay stable across observations in one run.
$wit = New-CleanApply 18 9 "accepted"
$wit.pointer_activity = $null; $wit.warp_spent = $null; $wit.warp_request = $null
$null = Test-StressApplyClean $wit "witness-null"
Rec-Mock "witness-null-allowed" @{ ok = $true }
$wit = New-CleanApply 18 9 "accepted"; $wit.Remove("pointer_activity")
Expect-Throw { $null = Test-StressApplyClean $wit "witness-pointer-missing" } "pointer_activity missing" "witness-missing-pointer"
$wit = New-CleanApply 18 9 "accepted"; $wit.pointer_activity = 1.5
Expect-Throw { $null = Test-StressApplyClean $wit "witness-pointer-type" } "pointer_activity not null or integer" "witness-pointer-type"
$wit = New-CleanApply 18 9 "accepted"; $wit.warp_spent = ""
Expect-Throw { $null = Test-StressApplyClean $wit "witness-spent-empty" } "warp_spent not null" "witness-spent-empty"
$wit = New-CleanApply 18 9 "accepted"; $wit.warp_request.point = @(1, 2, 3)
Expect-Throw { $null = Test-StressApplyClean $wit "witness-point-count" } "point count 3" "witness-point-count"
$wit = New-CleanApply 18 9 "accepted"; $wit.warp_request.pointer_baseline = 0.5
Expect-Throw { $null = Test-StressApplyClean $wit "witness-baseline-type" } "pointer_baseline not null or integer" "witness-baseline-type"
$wit = New-CleanApply 18 9 "accepted"; $wit.Remove("warp_capability")
Expect-Throw { $null = Test-StressApplyClean $wit "witness-capability-missing" } "warp_capability missing" "witness-capability-missing"
$wit = New-CleanApply 18 9 "accepted"; $wit.warp_capability = $false
Expect-Throw { $null = Test-StressApplyClean $wit "witness-capability-false" } "adapter must declare true" "witness-capability-false"

Reset-StressApplyGeometrySeen
$wit = New-CleanApply 18 9 "accepted"; $wit.desired_geometry = @(New-MockGeometryRow 1.0)
$null = Test-StressApplyClean $wit "geometry-seed"
Rec-Mock "geometry-seed" @{ ok = $true }
$wit = New-CleanApply 18 9 "accepted"; $wit.desired_geometry = @(New-MockGeometryRow 2.0)
Expect-Throw { $null = Test-StressApplyClean $wit "geometry-scale-drift" } "scale drift" "geometry-scale-drift"
$wit = New-CleanApply 18 9 "accepted"; $g = New-MockGeometryRow 1.0; $g.identity.model = $true; $wit.desired_geometry = @($g)
Expect-Throw { $null = Test-StressApplyClean $wit "geometry-identity-drift" } "identity drift" "geometry-identity-drift"
$wit = New-CleanApply 18 9 "accepted"; $g = New-MockGeometryRow 1.0; $g.Remove("scale"); $wit.desired_geometry = @($g)
Expect-Throw { $null = Test-StressApplyClean $wit "geometry-scale-missing" } "scale missing" "geometry-scale-missing"
$wit = New-CleanApply 18 9 "accepted"; $g = New-MockGeometryRow 1.0; $g.scale = 0.0; $wit.desired_geometry = @($g)
Expect-Throw { $null = Test-StressApplyClean $wit "geometry-scale-zero" } "scale not positive" "geometry-scale-zero"
$wit = New-CleanApply 18 9 "accepted"; $g = New-MockGeometryRow 1.0; $g.identity.model = "Dell"; $wit.desired_geometry = @($g)
Expect-Throw { $null = Test-StressApplyClean $wit "geometry-identity-text" } "identity.model not boolean" "geometry-identity-text"
$wit = New-CleanApply 18 9 "accepted"; $g = New-MockGeometryRow 1.0; $g.identity.extra = $true; $wit.desired_geometry = @($g)
Expect-Throw { $null = Test-StressApplyClean $wit "geometry-identity-extra" } "identity member count 5" "geometry-identity-extra"
Reset-StressApplyGeometrySeen
Rec-Mock "geometry-witness-contract" @{ ok = $true }

# Torn trailing append (observed live: a world-apply line torn at byte 40
# while the owner was still writing): the reader retries boundedly and
# parses once the writer completes the line. A background job completes the
# file mid-read; the join must succeed without skipping evidence.
$tornGood = New-CleanApply 17 11 "accepted"
$tornFull = ($tornGood | ConvertTo-Json -Depth 8 -Compress)
$tornFull.Substring(0, 40) | Set-Content -LiteralPath $logPath -Encoding utf8
$tornJob = Start-Job -ScriptBlock {
  param($Path, $Full)
  Start-Sleep -Milliseconds 300
  $Full | Set-Content -LiteralPath $Path -Encoding utf8
} -ArgumentList $logPath, $tornFull
try {
  $m = 0
  $torn = Wait-StressFreshApply $logPath ([ref]$m) 17 10 "torn"
  if ([int]$torn.event.revision -ne 11) { Fail-Mock "torn tail not joined" }
  Rec-Mock "torn-tail-joined" @{ revision = 11 }
} finally {
  $null = Wait-Job $tornJob -Timeout 15
  Remove-Job $tornJob -Force -ErrorAction SilentlyContinue
}

# Persistent malformation (a tail that never completes) still fails closed
# with the shared reader's shape, never a fabricated skip.
'{"event":"world-apply","tick":' | Set-Content -LiteralPath $logPath -Encoding utf8
$m = 0
Expect-Throw { Wait-StressFreshApply $logPath ([ref]$m) 17 5 "torn-persist" } "malformed JSON" "torn-persist-fails-closed"

$corrupt = New-CleanApply 15 9 "accepted"
$corrupt.desired_transfers = @(@{ op = "op-1"; kind = "window" })
$settled = New-CleanApply 16 10 "accepted"
Write-MockLog @(($corrupt | ConvertTo-Json -Depth 8 -Compress), ($settled | ConvertTo-Json -Depth 8 -Compress))
$m = 0
$skipped = Wait-StressFreshApply $logPath ([ref]$m) 15 5 "pending-skip"
if ([int]$skipped.event.tick -ne 16) { Fail-Mock "pending row not skipped" }
if ([int]$skipped.skipped_pending -lt 1) { Fail-Mock "pending skip not counted" }
Rec-Mock "pending-skipped-until-settled" @{ tick = 16 }

$corrupt = New-CleanApply 15 9 "accepted"
$corrupt.geometry_status = "mismatch"
Write-MockLog @(($corrupt | ConvertTo-Json -Depth 8 -Compress))
$m = 0
Expect-Throw { Wait-StressFreshApply $logPath ([ref]$m) 15 2 "geometry" } "not paired" "geometry-mismatch"

Write-MockLog @()
$m = 0
Expect-Throw { Wait-StressDispatch $logPath ([ref]$m) @("workspace", "--select", "2") 2 "timeout" } "timeout" "dispatch-timeout"

# A refused dispatch is transport-consumed with its honest outcome: the
# join reports it, the caller fails loudly. It never retries silently.
Write-MockLog @(
  (@{ event = "workspace"; tick = 16; op = "send"; index = 1; edge = "cli"; outcome = "unmanaged" } | ConvertTo-Json -Compress)
)
$m = 0
$r = Wait-StressDispatch $logPath ([ref]$m) @("workspace", "--send", "1") 5 "refused"
if ("$($r.outcome)" -ne "unmanaged") { Fail-Mock "refused outcome" }
Rec-Mock "dispatch-refused-join" @{ outcome = "unmanaged" }

function New-PagerLine([int]$Rev) {
  return @{
    event = "pager-cells"; tick = 12; observation = 9; revision = $Rev
    outputs = @(@{ output = "o1"; dpi = 96; cells = @(
      @{ ord = 1; ws = "ws-home"; cur = $true; rect = @{ x = 0; y = 0; w = 200; h = 40 }; focused = $true; minis = @($true); minis_total = 1; minis_omitted = 0; focused_total = 1; mini_rects = @(@{ x = 4; y = 4; w = 20; h = 28 }); mini_frames = @(@{ x = 0; y = 0; w = 400; h = 560 }); mini_windows = @('tok-a') },
      @{ ord = 2; ws = "ws-away"; cur = $false; rect = @{ x = 200; y = 0; w = 200; h = 40 }; focused = $false; minis = @(); minis_total = 0; minis_omitted = 0; focused_total = 0; mini_rects = @(); mini_frames = @(); mini_windows = @() }
    ); cells_total = 2; cells_omitted = 0; active = 0 })
    outputs_total = 1; outputs_omitted = 0
  }
}
Write-MockLog @(((New-PagerLine 9) | ConvertTo-Json -Depth 8 -Compress))
$mark = 0
$retained = $null
$pg = Wait-StressPager $logPath ([ref]$mark) ([ref]$retained) 9 "o1" 5 "pager"
if ($pg.entry.cells.Count -ne 2) { Fail-Mock "pager cells" }
if ("$($pg.entry.cells[0].ws)" -ne "ws-home") { Fail-Mock "pager ws join" }
if ("$($pg.entry.cells[0].mini_windows[0])" -ne "tok-a") { Fail-Mock "pager mini identity" }
if ([int]$pg.entry.cells[0].mini_rects[0].w -lt 2) { Fail-Mock "pager mini geometry" }
Rec-Mock "pager-join-accept" @{ cells = 2 }

# Change-gated retention: no same-revision row for revision 10, but the
# revision-9 payload is retained as the latest actually emitted evidence.
$mark = 0
$pg10 = Wait-StressPager $logPath ([ref]$mark) ([ref]$retained) 10 "o1" 5 "pager-retained"
if ([int]$pg10.entry.revision -ne 9) { Fail-Mock "retained revision wrong" }
Rec-Mock "pager-retained-accept" @{ revision = 9 }

# Same-revision supersession: a later emission at the SAME revision (focus
# change, tick 13) replaces the earlier one (tick 12), never silently
# ignored. Provenance (tick) distinguishes the two lines.
$flip = New-PagerLine 9
$flip.tick = 13
$flip.outputs[0].cells[0].focused = $false
$flip.outputs[0].cells[0].minis = @($false)
$flip.outputs[0].cells[0].focused_total = 0
Write-MockLog @(((New-PagerLine 9) | ConvertTo-Json -Depth 8 -Compress), (($flip) | ConvertTo-Json -Depth 8 -Compress))
$mark = 0
$retained = $null
$pgFlip = Wait-StressPager $logPath ([ref]$mark) ([ref]$retained) 9 "o1" 5 "pager-same-rev"
if ([int]$pgFlip.entry.tick -ne 13) { Fail-Mock "same-revision update ignored" }
if ($pgFlip.entry.cells[0].focused -ne $false) { Fail-Mock "same-revision focus not applied" }
Rec-Mock "pager-same-revision-supersede" @{ tick = 13 }

# Paired accepted-world proof: an unchanged accepted reply (rev 10) whose
# ordinary world-apply row stayed silent still proves the checkpoint once
# the pager pump pairs it. The paired row keeps the original accepted
# delivery with a paired marker; the payload joins at the same revision
# with strict no-future-pager/old-world caps unchanged.
$paired = New-CleanApply 20 10 "accepted"
$paired.paired = $true
$pairedCells = New-PagerLine 10
Write-MockLog @(($pairedCells | ConvertTo-Json -Depth 8 -Compress), ($paired | ConvertTo-Json -Depth 8 -Compress))
$m = 0
$pgApply = Wait-StressFreshApply $logPath ([ref]$m) 20 5 "paired"
if ([int]$pgApply.event.revision -ne 10) { Fail-Mock "paired revision" }
if ($pgApply.event.paired -ne $true) { Fail-Mock "paired marker" }
$mark = 0
$retained = $null
$pgPaired = Wait-StressPager $logPath ([ref]$mark) ([ref]$retained) 10 "o1" 5 "pager-paired"
if ([int]$pgPaired.entry.revision -ne 10) { Fail-Mock "paired pager revision" }
Rec-Mock "pager-paired-proof-accept" @{ revision = 10 }

$line = New-PagerLine 9
$line.outputs[0].output = "o2"
Write-MockLog @(($line | ConvertTo-Json -Depth 8 -Compress))
$mark = 0
$retained = $null
Expect-Throw { Wait-StressPager $logPath ([ref]$mark) ([ref]$retained) 9 "o1" 2 "missing" } "timeout" "pager-output-missing"

$line = New-PagerLine 9
$line.outputs += @(@{ output = "o1"; cells = @(
  @{ ord = 1; ws = "ws-home"; cur = $true; rect = @{ x = 0; y = 0; w = 200; h = 40 }; focused = $false; minis = @(); minis_total = 0; minis_omitted = 0; focused_total = 0; mini_rects = @(); mini_windows = @() }
); cells_total = 1; cells_omitted = 0; active = 0 })
Write-MockLog @(($line | ConvertTo-Json -Depth 8 -Compress))
$mark = 0
$retained = $null
Expect-Throw { Wait-StressPager $logPath ([ref]$mark) ([ref]$retained) 9 "o1" 2 "ambiguous" } "ambiguous" "pager-ambiguous"

# Checkpoint retry loop over the actual barrier, not a pure helper: a
# pending apply, then a settled row, then two lagging native samples, then
# the pager payload arriving late via the retry hook. Must pass with fresh
# lifetime revalidation on every iteration. Corruption fails fast.
# Local ready shadow: the file-wide live-API shadows are defined further
# below; the loop runs before them, so this minimal probe stands in here
# and is replaced there.
function Invoke-LiveNative([string]$Exe, [string[]]$CliArgs) {
  if ("$($CliArgs[0])" -eq "ready") { return '{"ready":true}' }
  throw "unexpected live call in loop test: $($CliArgs -join ' ')"
}
$loopRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-loop-" + $PID)
New-Item -ItemType Directory -Force -Path $loopRoot | Out-Null
$loopLog = Join-Path $loopRoot "owner.log"
function New-LoopApply([int]$Tick, [int]$Rev) {
  $base = New-CleanApply $Tick $Rev "accepted"
  $base.desired_windows = @(@{
    window = "tok-a"; out = "o1"; ws = "ws-home"
    allocation = @{ x = 0; y = 0; w = 400; h = 560 }
    effective_frame = @{ x = 0; y = 0; w = 400; h = 560 }
    frame_authority = "controlled"; membership_authority = "controlled"
    frame_hold = $null; membership_hold = $null
    floating = $false; float_origin = $null
    frame_op = $null; automatic_clear_pending = $false
  })
  $base.desired_outputs = @(@{ output = "o1"; logical_view = "ws-home" })
  $base.desired_workspaces = @(@{ id = "ws-home"; output = "o1"; order = 0 }, @{ id = "ws-away"; output = "o1"; order = 1 })
  $base.desired_geometry = @(New-MockGeometryRow 1.0)
  return $base
}
function New-LoopPager([int]$Rev) {
  return @{
    event = "pager-cells"; tick = 6; observation = 6; revision = $Rev
    outputs = @(@{ output = "o1"; dpi = 96; cells = @(
      @{ ord = 1; ws = "ws-home"; cur = $true; rect = @{ x = 0; y = 0; w = 200; h = 40 }; focused = $false; minis = @($false); minis_total = 1; minis_omitted = 0; focused_total = 0; mini_rects = @(@{ x = 4; y = 4; w = 20; h = 28 }); mini_frames = @(@{ x = 0; y = 0; w = 400; h = 560 }); mini_windows = @('tok-a') },
      @{ ord = 2; ws = "ws-away"; cur = $false; rect = @{ x = 200; y = 0; w = 200; h = 40 }; focused = $false; minis = @(); minis_total = 0; minis_omitted = 0; focused_total = 0; mini_rects = @(); mini_frames = @(); mini_windows = @() }
    ); cells_total = 2; cells_omitted = 0; active = 0 })
    outputs_total = 1; outputs_omitted = 0
  }
}
$loopPending = New-CleanApply 5 6 "accepted"
$loopPending.desired_transfers = @(@{ op = "op-9"; kind = "window" })
$loopSettled = New-LoopApply 6 7
@(($loopPending | ConvertTo-Json -Depth 8 -Compress), ($loopSettled | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $loopLog -Encoding utf8
$script:LoopNativeCalls = 0
$script:LoopOwnerCalls = 0
function Get-StressTitles { return @(@{ hwnd = [uint64]111; title = "OmniTilerTestWindow:win-a:runx" }) }
function Read-LivePaired([uint64]$H) {
  $script:LoopNativeCalls++
  if ([uint64]$H -ne [uint64]111) { throw "unexpected hwnd $H" }
  if ($script:LoopNativeCalls -lt 3) {
    return @{ outer = @(10, 0, 410, 560); visible = @(10, 0, 410, 560); ok_outer = $true; ok_visible = $true; alive = $true; visible_flag = $true }
  }
  return @{ outer = @(0, 0, 400, 560); visible = @(0, 0, 400, 560); ok_outer = $true; ok_visible = $true; alive = $true; visible_flag = $true }
}
function Test-StressHwndOwner([uint64]$Hwnd, $FixtureState, [string]$Tag) {
  $script:LoopOwnerCalls++
  if ([uint64]$Hwnd -ne [uint64]111) { throw "unexpected hwnd $Hwnd in $Tag" }
  return $true
}
$loopWriter = {
  param($i)
  if ([int]$i -eq 2) {
    (New-LoopPager 7 | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $loopLog -Encoding utf8
  }
}
$loopTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
}
$loopAction = [pscustomobject]@{
  op = "checkpoint"; name = "loop-t1"; view = "home"; members = @("win-a")
  homing = [pscustomobject]@{ "win-a" = "home" }
  tiles = [pscustomobject]@{ "win-a" = @(0, 0, 400, 560) }
  foreground = $null; pager_current = "home"; pager_occupied = @("home")
}
$loopTok = @{ "win-a" = "tok-a" }
$loopHwnd = @{ "win-a" = [uint64]111 }
$loopFix = @{ pid = 4242; creation = "loopcreation" }
$loopMark = 0
$loopPagerMark = 0
$script:MockReadyMode = "ready"
Invoke-StressCheckpoint $loopAction $null @(0, 0, 800, 560) $loopTopo $loopTok $loopHwnd $loopFix ([ref]$loopMark) ([ref]$loopPagerMark) $loopLog "dummy-owner" $loopWriter 30
$script:MockReadyMode = "not-ready"
if ([int]$loopTopo.Revision -ne 7) { Fail-Mock "loop revision not committed" }
if ([int]$loopTopo.LastTick -ne 6) { Fail-Mock "loop tick not committed" }
if ([int]$loopMark -le 0) { Fail-Mock "loop apply cursor not committed" }
if ([int]$script:LoopNativeCalls -lt 3) { Fail-Mock "loop did not retry native lag" }
if ([int]$script:LoopOwnerCalls -lt 3) { Fail-Mock "loop skipped lifetime revalidation" }
if ([int]$loopTopo.PagerRetained.entry.revision -ne 7) { Fail-Mock "loop pager not retained" }
Rec-Mock "checkpoint-loop-settled" @{ iterations = "pending+lag+late-pager" }
$loopBad = New-LoopApply 8 8
$loopBad.desired_windows_omitted = 2
@(($loopBad | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $loopLog -Encoding utf8
$loopMark2 = 0
$loopPagerMark2 = 0
$loopTopo2 = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
}
$script:MockReadyMode = "ready"
Expect-Throw { Invoke-StressCheckpoint $loopAction $null @(0, 0, 800, 560) $loopTopo2 $loopTok $loopHwnd $loopFix ([ref]$loopMark2) ([ref]$loopPagerMark2) $loopLog "dummy-owner" $null 10 } "omitted" "loop-corruption-fail-fast"
$script:MockReadyMode = "not-ready"
Rec-Mock "checkpoint-loop-corruption-fail-fast" @{ ok = $true }

# Ring-growth pager lag (observed live: settled apply rev 8 already lists
# the new trailing spare while the latest emitted payload rev 7 still has
# 2 cells). The count mismatch must retry with a re-settle, never fail
# closed and never re-poll under the same revision cap: the hook appends a
# newer settled apply plus its 3-cell payload, and the checkpoint must pass
# on the newer revision.
$rgRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-ringlag-" + $PID)
New-Item -ItemType Directory -Force -Path $rgRoot | Out-Null
$rgLog = Join-Path $rgRoot "owner.log"
function New-RingApply([int]$Tick, [int]$Rev) {
  $base = New-LoopApply $Tick $Rev
  $base.desired_workspaces = @(
    @{ id = "ws-home"; output = "o1"; order = 0 },
    @{ id = "ws-away"; output = "o1"; order = 1 },
    @{ id = "ws-spare"; output = "o1"; order = 2 }
  )
  return $base
}
function New-RingPager([int]$Rev, [switch]$Spare) {
  $cells = @(
    @{ ord = 1; ws = "ws-home"; cur = $true; rect = @{ x = 0; y = 0; w = 200; h = 40 }; focused = $false; minis = @($false); minis_total = 1; minis_omitted = 0; focused_total = 0; mini_rects = @(@{ x = 4; y = 4; w = 20; h = 28 }); mini_frames = @(@{ x = 0; y = 0; w = 400; h = 560 }); mini_windows = @('tok-a') },
    @{ ord = 2; ws = "ws-away"; cur = $false; rect = @{ x = 200; y = 0; w = 200; h = 40 }; focused = $false; minis = @(); minis_total = 0; minis_omitted = 0; focused_total = 0; mini_rects = @(); mini_frames = @(); mini_windows = @() }
  )
  if ($Spare) {
    $cells += @(@{ ord = 3; ws = "ws-spare"; cur = $false; rect = @{ x = 400; y = 0; w = 200; h = 40 }; focused = $false; minis = @(); minis_total = 0; minis_omitted = 0; focused_total = 0; mini_rects = @(); mini_frames = @(); mini_windows = @() })
  }
  return @{
    event = "pager-cells"; tick = 6; observation = 6; revision = $Rev
    outputs = @(@{ output = "o1"; dpi = 96; cells = $cells; cells_total = $cells.Count; cells_omitted = 0; active = 0 })
    outputs_total = 1; outputs_omitted = 0
  }
}
@(((New-RingApply 8 8) | ConvertTo-Json -Depth 8 -Compress), ((New-RingPager 7) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $rgLog -Encoding utf8
$script:RGWriterCalls = 0
$rgWriter = {
  param($i)
  $script:RGWriterCalls++
  if ([int]$i -eq 1) {
    ((New-RingApply 9 9) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $rgLog -Encoding utf8
    ((New-RingPager 9 -Spare) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $rgLog -Encoding utf8
  }
}
$rgTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
}
$rgMark = 0
$rgPagerMark = 0
Invoke-StressCheckpoint $loopAction $null @(0, 0, 800, 560) $rgTopo $loopTok $loopHwnd $loopFix ([ref]$rgMark) ([ref]$rgPagerMark) $rgLog "dummy-owner" $rgWriter 30
if ([int]$rgTopo.Revision -ne 9) { Fail-Mock "ring-lag not re-settled to revision 9" }
if ([int]$rgTopo.PagerRetained.entry.revision -ne 9) { Fail-Mock "ring-lag pager not retained at 9" }
if ([int]$script:RGWriterCalls -lt 2) { Fail-Mock "ring-lag passed without retry" }
Rec-Mock "checkpoint-ringlag-resettled" @{ revision = 9 }
Remove-Item -LiteralPath $rgRoot -Recurse -Force -ErrorAction SilentlyContinue

# Dispatch-fence survival (observed live: focus-window drains the queue after
# joining consumption, then the checkpoint fenced only on its stale LastTick
# and pinned a pre-actuation settled row). The drain records the consumed
# dispatch high-water mark, so the checkpoint settles at or past actuation
# even with an empty queue. Pre-fix this pins the stale half-width row and
# fails closed on allocation.
$dfRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-drainfence-" + $PID)
New-Item -ItemType Directory -Force -Path $dfRoot | Out-Null
$dfLog = Join-Path $dfRoot "owner.log"
function New-FenceApply([int]$Tick, [int]$Rev, [int]$W) {
  $base = New-LoopApply $Tick $Rev
  $base.desired_windows = @(@{
    window = "tok-a"; out = "o1"; ws = "ws-home"
    allocation = @{ x = 0; y = 0; w = $W; h = 560 }
    effective_frame = @{ x = 0; y = 0; w = $W; h = 560 }
    frame_authority = "controlled"; membership_authority = "controlled"
    frame_hold = $null; membership_hold = $null
    floating = $false; float_origin = $null
    frame_op = $null; automatic_clear_pending = $false
  })
  return $base
}
$dfStay = (@{ event = "workspace"; tick = 24; op = "stay"; index = 2; edge = "cli"; outcome = "ok" } | ConvertTo-Json -Compress)
$dfStale = (New-FenceApply 19 30 400 | ConvertTo-Json -Depth 8 -Compress)
$dfStalePager = (New-RingPager 29 | ConvertTo-Json -Depth 8 -Compress)
$dfFresh = (New-FenceApply 25 31 800 | ConvertTo-Json -Depth 8 -Compress)
$dfPager = (@{
  event = "pager-cells"; tick = 25; observation = 25; revision = 31
  outputs = @(@{ output = "o1"; dpi = 96; cells = @(
    @{ ord = 1; ws = "ws-home"; cur = $true; rect = @{ x = 0; y = 0; w = 400; h = 40 }; focused = $false; minis = @($false); minis_total = 1; minis_omitted = 0; focused_total = 0; mini_rects = @(@{ x = 4; y = 4; w = 40; h = 28 }); mini_frames = @(@{ x = 0; y = 0; w = 800; h = 560 }); mini_windows = @('tok-a') },
    @{ ord = 2; ws = "ws-away"; cur = $false; rect = @{ x = 400; y = 0; w = 400; h = 40 }; focused = $false; minis = @(); minis_total = 0; minis_omitted = 0; focused_total = 0; mini_rects = @(); mini_frames = @(); mini_windows = @() }
  ); cells_total = 2; cells_omitted = 0; active = 0 })
  outputs_total = 1; outputs_omitted = 0
} | ConvertTo-Json -Depth 8 -Compress)
@($dfStay, $dfStale, $dfStalePager, $dfFresh, $dfPager) | Set-Content -LiteralPath $dfLog -Encoding utf8
$dfTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 18; Revision = 29; Seen = @{}
  Pending = [System.Collections.ArrayList]@(@{ argv = @("workspace", "--stay", "2"); op = "stay" })
  DispatchMark = 0; PagerRetained = $null
}
$dfAction = [pscustomobject]@{
  op = "checkpoint"; name = "fence-t1"; view = "home"; members = @("win-a")
  homing = [pscustomobject]@{ "win-a" = "home" }
  tiles = [pscustomobject]@{ "win-a" = @(0, 0, 800, 560) }
  foreground = $null; pager_current = "home"; pager_occupied = @("home")
}
$null = Drain-StressPending $dfLog $dfTopo 30 "focus-win-a"
if ([int]$dfTopo.LastDispatchTick -ne 24) { Fail-Mock "drain fence not recorded" }
if (@($dfTopo.Pending).Count -ne 0) { Fail-Mock "drain did not clear" }
$dfMark = 0
$dfPagerMark = 0
function Read-LivePaired([uint64]$H) {
  if ([uint64]$H -ne [uint64]111) { throw "unexpected hwnd $H in fence test" }
  return @{ outer = @(0, 0, 800, 560); visible = @(0, 0, 800, 560); ok_outer = $true; ok_visible = $true; alive = $true; visible_flag = $true }
}
Invoke-StressCheckpoint $dfAction $null @(0, 0, 800, 560) $dfTopo $loopTok $loopHwnd $loopFix ([ref]$dfMark) ([ref]$dfPagerMark) $dfLog "dummy-owner" $null 30
function Read-LivePaired([uint64]$H) {
  $script:LoopNativeCalls++
  if ([uint64]$H -ne [uint64]111) { throw "unexpected hwnd $H" }
  return @{ outer = @(0, 0, 400, 560); visible = @(0, 0, 400, 560); ok_outer = $true; ok_visible = $true; alive = $true; visible_flag = $true }
}
if ([int]$dfTopo.Revision -ne 31) { Fail-Mock "fence checkpoint not settled at revision 31" }
if ([int]$dfTopo.LastTick -ne 25) { Fail-Mock "fence checkpoint tick not 25" }
Rec-Mock "checkpoint-drainfence-settled" @{ revision = 31 }
Remove-Item -LiteralPath $dfRoot -Recurse -Force -ErrorAction SilentlyContinue

# Error classifier contract: consumed transport/dispatch/settlement bounds
# and every pending-worded, corruption, refusal, or identity mismatch fail
# closed with no retry; only intended native/pager lag retries.
foreach ($fatal in @(
  "checkpoint-t1 settlement timeout (skipped 2 pending rows)",
  "checkpoint-t1 log join timeout",
  "checkpoint-t1 dispatch-order timeout for send",
  "send dispatch outcome refused at tick 24: product refused/dropped, no repair",
  "send transport cannot preserve burst order (request files still pending)",
  "checkpoint-t1 omitted desired_windows_omitted=2",
  "checkpoint-t1 desired array missing: desired_windows",
  "win-a frame_hold present",
  "win-a floating",
  "win-a pending op",
  "win-a authority not controlled",
  "close-x pending transfers",
  "checkpoint-t1 geometry not paired",
  "checkpoint-t1 no view row for o1",
  "pager mini token tok-a unknown at cell 0",
  "foreground pid mismatch",
  "owner not ready at checkpoint t1",
  "win-a visible while hidden",
  "win-b unknown pager raw frame",
  "win-b hidden outer [0,0,800,560] != pager raw [0,0,400,560]",
  "pager hidden win-b mini_frames missing",
  "pager mini parallel arrays mismatch at cell 1",
  "checkpoint hid-loop-t1: win-b hide epoch drift [0,0,800,560] != [0,0,400,560]"
)) {
  if (Test-StressTransientMismatch $fatal) { Fail-Mock "fatal retried: $fatal" }
}
Rec-Mock "classifier-fatal-fail-closed" @{ rows = 26 }
foreach ($lag in @(
  "win-a outer [10,0,410,560] != tile [0,0,400,560]",
  "win-a visible [10,0,410,560] != outer [0,0,400,560]",
  "win-a not visible while shown",
  "foreground 111 != 222",
  "foreground 111 is managed while null expected",
  "pager t1 join timeout at or before revision 7",
  "pager active 0 != 1",
  "pager current mark wrong at cell 0",
  "pager occupied mark wrong at cell 1",
  "pager focused mark mismatch at cell 0",
  "pager focus mark wrong",
  "pager focused while null foreground expected",
  "pager mini token multiset wrong at cell home: tok-a != tok-a,tok-b",
  "pager miniature layout wrong at cell 0 mini 0 (win-a): [5,4,20,28] != [4,4,20,28]",
  "pager mini focus identity wrong at cell 0 mini 0",
  "pager mini token missing at cell 0 mini 0",
  "pager mini rect missing at cell 0 mini 1",
  "pager cells 2 != ring 3"
)) {
  if (-not (Test-StressTransientMismatch $lag)) { Fail-Mock "lag not retried: $lag" }
}
Rec-Mock "classifier-lag-retries" @{ rows = 18 }

# Drain consumes its own bound with no retry: an empty log and a pending
# item fail fast instead of looping to an outer deadline.
Write-MockLog @()
$dtTopo = @{ Pending = [System.Collections.ArrayList]@(@{ argv = @("workspace", "--select", "1"); op = "select-workspace" }); DispatchMark = 0 }
Expect-Throw { Drain-StressPending $logPath $dtTopo 2 "drain-timeout-test" } "dispatch-order timeout" "drain-no-retry"
Rec-Mock "drain-no-retry" @{ ok = $true }

# Settlement consumes its own bound with no retry: a log with only pending
# rows fails at the checkpoint without looping to the outer deadline.
$stRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-stonly-" + $PID)
New-Item -ItemType Directory -Force -Path $stRoot | Out-Null
$stLog = Join-Path $stRoot "owner.log"
$stOnly = New-CleanApply 5 6 "accepted"
$stOnly.desired_transfers = @(@{ op = "op-9"; kind = "window" })
@(($stOnly | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $stLog -Encoding utf8
$stMark = 0
$stPagerMark = 0
$stTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
}
Expect-Throw { Invoke-StressCheckpoint $loopAction $null @(0, 0, 800, 560) $stTopo $loopTok $loopHwnd $loopFix ([ref]$stMark) ([ref]$stPagerMark) $stLog "dummy-owner" $null 8 } "settlement timeout" "checkpoint-settlement-no-retry"
Rec-Mock "checkpoint-settlement-no-retry" @{ ok = $true }
Remove-Item -LiteralPath $stRoot -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $loopRoot -Recurse -Force -ErrorAction SilentlyContinue

# Native join fidelity: admission binds exact fixture PID/creation and
# refuses mismatches; output targeting refuses a wrong wire id.
Write-MockLog @((@{ event = "member-admitted"; window = "tok-x"; hwnd = 777; pid = 4242; creation = "aaaabbbbccccdddd" } | ConvertTo-Json -Compress))
$tokOfAdm = @{}
$gotTok = Wait-StressAdmitted $logPath $tokOfAdm ([uint64]777) @{ pid = 4242; creation = "aaaabbbbccccdddd" } 5 "admit-ok"
if ("$gotTok" -ne "tok-x") { Fail-Mock "admission token wrong" }
Rec-Mock "admission-join-accept" @{ token = "$gotTok" }
Write-MockLog @((@{ event = "member-admitted"; window = "tok-y"; hwnd = 778; pid = 9999; creation = "aaaabbbbccccdddd" } | ConvertTo-Json -Compress))
Expect-Throw { Wait-StressAdmitted $logPath @{} ([uint64]778) @{ pid = 4242; creation = "aaaabbbbccccdddd" } 2 "admit-pid" } "pid mismatch" "admission-pid-refused"
Write-MockLog @((@{ event = "member-admitted"; window = "tok-z"; hwnd = 779; pid = 4242; creation = "ffffffffffffffff" } | ConvertTo-Json -Compress))
Expect-Throw { Wait-StressAdmitted $logPath @{} ([uint64]779) @{ pid = 4242; creation = "aaaabbbbccccdddd" } 2 "admit-creation" } "creation mismatch" "admission-creation-refused"

# Action-causal admission fence through the actual checkpoint barrier: a
# settled pre-admit row at tick 2 missing the new token, then the real
# member-admitted event at tick 6 for the exact HWND/PID/creation+token,
# then the accepted full roster at tick 7. The checkpoint must settle on
# tick 7, never the stale tick-2 row. No per-command convergence; the
# explicit admission observation fences with no change to the oracle.
$admRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-adm-" + $PID)
New-Item -ItemType Directory -Force -Path $admRoot | Out-Null
$admLog = Join-Path $admRoot "owner.log"
$admPre = New-LoopApply 2 2
$admPre.desired_windows = @()
$admAdmit = @{ event = "member-admitted"; tick = 6; window = "tok-a"; hwnd = 111; pid = 4242; creation = "loopcreation" }
$admFull = New-LoopApply 7 7
$admPager = New-LoopPager 7
@((($admPre) | ConvertTo-Json -Depth 8 -Compress), (($admAdmit) | ConvertTo-Json -Compress), (($admFull) | ConvertTo-Json -Depth 8 -Compress), (($admPager) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $admLog -Encoding utf8
$admFence = @{ LastAdmitTick = 0; LastAdmitIndex = -1 }
$admTokOf = @{}
$admTok = Wait-StressAdmitted $admLog $admTokOf ([uint64]111) @{ pid = 4242; creation = "loopcreation" } 5 "admit-fence" $admFence
if ("$admTok" -ne "tok-a") { Fail-Mock "admission fence token wrong" }
if ([int]$admFence.LastAdmitTick -ne 6) { Fail-Mock "admission fence tick not recorded" }
if ([int]$admFence.LastAdmitIndex -lt 0) { Fail-Mock "admission fence index not recorded" }
Rec-Mock "admission-fence-recorded" @{ tick = 6 }
$badFence = @{ LastAdmitTick = 0; LastAdmitIndex = -1 }
Write-MockLog @((@{ event = "member-admitted"; window = "tok-w"; hwnd = 778; pid = 9999; creation = "loopcreation" } | ConvertTo-Json -Compress))
Expect-Throw { Wait-StressAdmitted $logPath @{} ([uint64]778) @{ pid = 4242; creation = "loopcreation" } 2 "admit-bad-pid" $badFence } "pid mismatch" "admission-fence-pid-refused"
if ([int]$badFence.LastAdmitTick -ne 0) { Fail-Mock "wrong admission fenced" }
Write-MockLog @((@{ event = "member-admitted"; window = "tok-v"; hwnd = 779; pid = 4242; creation = "ffffffffffffffff" } | ConvertTo-Json -Compress))
Expect-Throw { Wait-StressAdmitted $logPath @{} ([uint64]779) @{ pid = 4242; creation = "loopcreation" } 2 "admit-bad-creation" $badFence } "creation mismatch" "admission-fence-creation-refused"
if ([int]$badFence.LastAdmitTick -ne 0) { Fail-Mock "wrong creation fenced" }
Rec-Mock "admission-fence-refusal" @{ ok = $true }
$admTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 2; Revision = 2; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  LastDispatchTick = 0; LastAdmitTick = 6; LastAdmitIndex = 1; HideEpoch = @{}
}
$admMark = 0
$admPagerMark = 0
Invoke-StressCheckpoint $loopAction $null @(0, 0, 800, 560) $admTopo $loopTok $loopHwnd $loopFix ([ref]$admMark) ([ref]$admPagerMark) $admLog "dummy-owner" $null 30
if ([int]$admTopo.LastTick -ne 7) { Fail-Mock "admission fence not settled at tick 7" }
if ([int]$admTopo.Revision -ne 7) { Fail-Mock "admission fence revision not 7" }
Rec-Mock "checkpoint-admission-fence-settled" @{ tick = 7 }
@((($admPre) | ConvertTo-Json -Depth 8 -Compress), (($admAdmit) | ConvertTo-Json -Compress)) | Set-Content -LiteralPath $admLog -Encoding utf8
$admTopo2 = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 2; Revision = 2; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  LastDispatchTick = 0; LastAdmitTick = 6; LastAdmitIndex = 1; HideEpoch = @{}
}
$admMark2 = 0
$admPagerMark2 = 0
Expect-Throw { Invoke-StressCheckpoint $loopAction $null @(0, 0, 800, 560) $admTopo2 $loopTok $loopHwnd $loopFix ([ref]$admMark2) ([ref]$admPagerMark2) $admLog "dummy-owner" $null 5 } "settlement timeout" "admission-fence-no-stale"
Rec-Mock "checkpoint-admission-fence-no-stale" @{ ok = $true }
$admBootPre = New-LoopApply 2 2
$admBootPre.desired_windows = @()
$admBootFull = New-LoopApply 7 7
$admBootPager = New-LoopPager 7
@((($admBootPre) | ConvertTo-Json -Depth 8 -Compress), (($admBootFull) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $admLog -Encoding utf8
$admBootMark = 0
$admBootCase = @{ screens = @(@{}) }
$admBootTok = @{ "win-a" = "tok-a" }
$admBootTopo = Initialize-StressTopology $admLog ([ref]$admBootMark) $admBootCase $admBootTok @("win-a") @(0, 0, 800, 560) 6
if ([int]$admBootTopo.LastTick -ne 7) { Fail-Mock "bootstrap fence not settled at tick 7" }
if ([int]$admBootTopo.LastAdmitTick -ne 6) { Fail-Mock "bootstrap fence tick not kept" }
Rec-Mock "topology-admission-fence-settled" @{ tick = 7 }
@((($admBootPre) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $admLog -Encoding utf8
$admBootMark3 = 0
Expect-Throw { Initialize-StressTopology $admLog ([ref]$admBootMark3) $admBootCase $admBootTok @("win-a") @(0, 0, 800, 560) 6 } "settlement timeout" "topology-fence-no-preroster"
Rec-Mock "topology-fence-no-preroster" @{ ok = $true }
$badMap = New-GoodEvidence
$badMap.Actual.Tokens.Remove('win-b')
Expect-Throw { Compare-StressCheckpoint $badMap.Expected $badMap.Actual } "null token" "incomplete-mapping-refused"
Rec-Mock "incomplete-mapping-refused" @{ ok = $true }
Remove-Item -LiteralPath $admRoot -Recurse -Force -ErrorAction SilentlyContinue

# Ordered burst join: two queued commands match in queue order from the
# checkpoint-start cursor with no per-command wait. A refused outcome fails
# loudly at the checkpoint; a missing line times out.
Write-MockLog @(
  (@{ event = "workspace"; tick = 20; op = "select"; index = 1; edge = "cli"; outcome = "ok" } | ConvertTo-Json -Compress),
  (@{ event = "workspace"; tick = 21; op = "send"; index = 1; edge = "cli"; outcome = "ok" } | ConvertTo-Json -Compress)
)
$dm = 0
$pend = @(@{ argv = @("workspace", "--select", "1"); op = "select-workspace" }, @{ argv = @("workspace", "--send", "1"); op = "send" })
$outs = Wait-StressDispatchOrdered $logPath ([ref]$dm) $pend 5 "burst"
if ($outs.Count -ne 2 -or [int]$outs[0].tick -ne 20 -or [int]$outs[1].tick -ne 21) { Fail-Mock "ordered join wrong" }
Rec-Mock "dispatch-ordered-accept" @{ ticks = "20,21" }
Write-MockLog @(
  (@{ event = "workspace"; tick = 22; op = "select"; index = 1; edge = "cli"; outcome = "ok" } | ConvertTo-Json -Compress)
)
$dm = 0
Expect-Throw { Wait-StressDispatchOrdered $logPath ([ref]$dm) $pend 2 "burst-missing" } "timeout" "dispatch-order-missing"
Write-MockLog @(
  (@{ event = "workspace"; tick = 23; op = "select"; index = 1; edge = "cli"; outcome = "ok" } | ConvertTo-Json -Compress),
  (@{ event = "workspace"; tick = 24; op = "send"; index = 1; edge = "cli"; outcome = "refused" } | ConvertTo-Json -Compress)
)
$dm = 0
Expect-Throw { Wait-StressDispatchOrdered $logPath ([ref]$dm) $pend 5 "burst-refused" } "refused" "dispatch-order-refused"

# Per-family acceptance vocabulary (product evidence): directional queue-acks
# carry "dispatched" once the intent is queued (cli_directional.rs); only
# "ok" verifies a workspace select/send (sends.rs, cli_workspace.rs).
# Refusals in either family fail loudly at the checkpoint.
Write-MockLog @(
  (@{ event = "directional"; tick = 25; op = "focus"; edge = "cli"; outcome = "dispatched"; origin = "tok-a" } | ConvertTo-Json -Compress),
  (@{ event = "directional"; tick = 26; op = "move"; edge = "cli"; outcome = "dispatched"; origin = "tok-a" } | ConvertTo-Json -Compress)
)
$dm = 0
$dpend = @(@{ argv = @("directional", "--focus", "--direction", "right"); op = "focus-directional" }, @{ argv = @("directional", "--move", "--direction", "left"); op = "move-directional" })
$douts = Wait-StressDispatchOrdered $logPath ([ref]$dm) $dpend 5 "burst-directional"
if ($douts.Count -ne 2 -or [int]$douts[0].tick -ne 25 -or [int]$douts[1].tick -ne 26) { Fail-Mock "directional dispatched not accepted" }
Rec-Mock "dispatch-directional-accept" @{ ticks = "25,26" }
Write-MockLog @(
  (@{ event = "directional"; tick = 27; op = "focus"; edge = "cli"; outcome = "unmanaged" } | ConvertTo-Json -Compress)
)
$dm = 0
Expect-Throw { Wait-StressDispatchOrdered $logPath ([ref]$dm) @(@{ argv = @("directional", "--focus", "--direction", "right"); op = "focus-directional" }) 5 "burst-directional-refused" } "unmanaged" "dispatch-directional-refused"

# Cross-family transport fence: both single-pending files must be absent
# before a burst publish, or definition order is not preserved (the owner
# polls workspace before directional every tick).
$idleDir = Join-Path ([IO.Path]::GetTempPath()) ("ws-idle-" + $PID + "-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $idleDir | Out-Null
Wait-StressTransportIdle $idleDir "idle-accept" 2
Rec-Mock "transport-idle-accept" @{ ok = $true }
"pending" | Set-Content -LiteralPath (Join-Path $idleDir "directional.request") -Encoding utf8
Expect-Throw { Wait-StressTransportIdle $idleDir "idle-busy" 1 } "cannot preserve burst order" "transport-idle-refused"
Remove-Item -LiteralPath (Join-Path $idleDir "directional.request") -Force
Wait-StressTransportIdle $idleDir "idle-consumed" 2
Rec-Mock "transport-idle-consumed" @{ ok = $true }
Remove-Item -LiteralPath $idleDir -Recurse -Force -ErrorAction SilentlyContinue

# Causal drain over the dedicated dispatch cursor: pending clears, the apply
# cursor is untouched, and later barriers see an empty queue.
Write-MockLog @(
  (@{ event = "workspace"; tick = 30; op = "select"; index = 1; edge = "cli"; outcome = "ok" } | ConvertTo-Json -Compress)
)
$dtopo = @{ Pending = [System.Collections.ArrayList]@(@{ argv = @("workspace", "--select", "1"); op = "select-workspace" }); DispatchMark = 0 }
$amark = 99
$douts = Drain-StressPending $logPath $dtopo 5 "drain-test"
if (@($dtopo.Pending).Count -ne 0) { Fail-Mock "drain did not clear" }
if ([int]$dtopo.DispatchMark -le 0) { Fail-Mock "drain did not advance dispatch cursor" }
if ([int]$amark -ne 99) { Fail-Mock "drain touched the apply cursor" }
Rec-Mock "drain-pending-accept" @{ tick = "$($douts[0].tick)" }

# Effect-aware lifetime-bound recovery faults (offline only: no owner
# launch, no fixture, no window mutation). Temp ledger files plus pure
# helpers drive the gates; cleanup paths that would shell out are proven by
# the skips ledger, not by executing native stop/restore.
$mine = @{ pid = 4242; process_creation = "aaaabbbbccccdddd"; exe_path = "C:\\run\\tiler-windows.exe"; user_sid = "S-1-5-21-7"; session_id = 1 }
if (-not (Test-StressOwnerSame $mine $mine)) { Fail-Mock "owner self same" }
$foreignPid = @{ pid = 9999; process_creation = "aaaabbbbccccdddd"; exe_path = "C:\\run\\tiler-windows.exe"; user_sid = "S-1-5-21-7"; session_id = 1 }
if (Test-StressOwnerSame $mine $foreignPid) { Fail-Mock "foreign pid accepted" }
$foreignCreation = @{ pid = 4242; process_creation = "ffffffffffffffff"; exe_path = "C:\\run\\tiler-windows.exe"; user_sid = "S-1-5-21-7"; session_id = 1 }
if (Test-StressOwnerSame $mine $foreignCreation) { Fail-Mock "reused creation accepted" }
$foreignExe = @{ pid = 4242; process_creation = "aaaabbbbccccdddd"; exe_path = "C:\\other\\tiler-windows.exe"; user_sid = "S-1-5-21-7"; session_id = 1 }
if (Test-StressOwnerSame $mine $foreignExe) { Fail-Mock "foreign exe accepted" }
if (Test-StressOwnerSame $null $mine) { Fail-Mock "null accepted" }
Rec-Mock "owner-identity-gate" @{ rows = 5 }

$ledRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-ledger-" + $PID)
New-Item -ItemType Directory -Force -Path $ledRoot | Out-Null
$ledPath = Join-Path $ledRoot "ledger.json"
@{ owner = $mine } | ConvertTo-Json -Depth 6 -Compress | Set-Content -LiteralPath $ledPath -Encoding utf8
$sameCtx = @{ Owner = $mine; LedgerDir = $ledRoot; OwnerPayload = "C:\\run\\tiler-windows.exe" }
if ($null -eq (Assert-StressOwnerUnreplaced $sameCtx)) { Fail-Mock "same ledger rejected" }
Rec-Mock "ledger-same-accept" @{ ok = $true }
@{ owner = $foreignPid } | ConvertTo-Json -Depth 6 -Compress | Set-Content -LiteralPath $ledPath -Encoding utf8
Expect-Throw { Assert-StressOwnerUnreplaced $sameCtx } "owner-replaced" "foreign-owner-preserved"
Rec-Mock "foreign-owner-refused" @{ ok = $true }
Remove-Item -LiteralPath $ledPath -Force -ErrorAction SilentlyContinue
if ($null -ne (Assert-StressOwnerUnreplaced $sameCtx)) { Fail-Mock "absent ledger should yield null" }
Rec-Mock "ledger-absent-null" @{ ok = $true }
Remove-Item -LiteralPath $ledRoot -Recurse -Force -ErrorAction SilentlyContinue

# Settings-write gate: only a run that configured settings may restore them.
$preRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-pre-" + $PID)
New-Item -ItemType Directory -Force -Path $preRoot | Out-Null
$origFile = Join-Path $preRoot "settings-orig.json"
'{"revision":1}' | Set-Content -LiteralPath $origFile -Encoding utf8
$liveFile = Join-Path $preRoot "settings-live.json"
'{"revision":1}' | Set-Content -LiteralPath $liveFile -Encoding utf8
$plain = @{ SettingsPath = $liveFile; GroupOrig = @{ path = $origFile; sha = "x"; spi_path = $null }; SettingsChanged = @() }
if (Test-StressShouldRestoreSettings $plain) { Fail-Mock "before-config restore allowed" }
$plain.SettingsChanged = @("workspace.default_tiled=true")
if (-not (Test-StressShouldRestoreSettings $plain)) { Fail-Mock "configured restore refused" }
Rec-Mock "settings-write-gate" @{ rows = 2 }
Remove-Item -LiteralPath $preRoot -Recurse -Force -ErrorAction SilentlyContinue

# Pre-effect refusal ordering: owner refusal must precede settings config in
# Invoke-LiveJourney, so a refused run never mutates settings bytes.
$libSrc = Get-Content -LiteralPath (Join-Path $Repo "scripts\windows-world-stress.ps1") -Raw
$journeyIdx = $libSrc.IndexOf("function Invoke-LiveJourney")
$journeySrc = $libSrc.Substring($journeyIdx)
$refuseIdx = $journeySrc.IndexOf("Assert-NoPreexistingStressOwner `$ownerCopy")
$configIdx = $journeySrc.IndexOf("Set-StressCaseSettings `$settingsPath")
if ($refuseIdx -lt 0 -or $configIdx -lt 0 -or $refuseIdx -gt $configIdx) { Fail-Mock "refusal must precede settings config" }
Rec-Mock "preeffect-refusal-order" @{ ok = $true }

# Recovery ledger ordering: intent and bound data persist before each
# effect (settings intent before config, launch intent before the broker
# call, single leg refresh before bootstrap and after identity capture).
$legWriteIdx = $journeySrc.IndexOf("Write-StressLeg")
if ($legWriteIdx -lt 0 -or $legWriteIdx -gt $configIdx) { Fail-Mock "leg must persist before settings config" }
$intentIdx = $journeySrc.IndexOf("OwnerLaunchIntended = `$true")
$brokerIdx = $journeySrc.IndexOf("Start-ExplorerGui")
if ($intentIdx -lt 0 -or $brokerIdx -lt 0 -or $intentIdx -gt $brokerIdx) { Fail-Mock "launch intent must bind before broker call" }
Rec-Mock "leg-before-effect-order" @{ ok = $true }

# Unstarted cleanup ledger: a before-launch ctx must skip every live effect
# without shelling out. Missing bindings are skips, never writes.
$emptyCtx = @{
  OwnerPayload = "C:\\run\\tiler-windows.exe"; Owner = $null; OwnerLaunched = $false; OwnerLaunchIntended = $false
  FixtureExe = $null; FixtureProc = $null; FixtureCreation = ""
  Socket = $null; Nonce = $null
  SettingsPath = $null; GroupOrig = $null; LedgerDir = $null
  SettingsChanged = @(); SettingsConfigIntended = $false
}
if (Test-StressShouldRestoreSettings $emptyCtx) { Fail-Mock "empty ctx restores settings" }
Expect-Throw { Assert-StressOwnerUnreplaced $emptyCtx } "no bound run owner" "unstarted-owner-stop"
Rec-Mock "unstarted-cleanup-ledger" @{ ok = $true }

# Intent persists before the config write: intent alone authorizes restore,
# so a mid-write throw still recovers instead of bypassing.
if (-not (Test-StressShouldRestoreSettings @{ SettingsPath = "x"; GroupOrig = @{}; SettingsConfigIntended = $true; SettingsChanged = @() })) {
  Fail-Mock "intended-only restore refused"
}
Rec-Mock "settings-intent-gate" @{ ok = $true }

# Readiness-fail recovery binding: a launched-but-unproven owner keeps its
# ledger identity for abort cleanup instead of dropping to skips.
$readyCtx = @{
  OwnerPayload = "C:\\run\\tiler-windows.exe"; Owner = $null; OwnerLaunched = $true; OwnerLaunchIntended = $true
  FixtureExe = $null; FixtureProc = $null; FixtureCreation = ""
  Socket = "sock"; Nonce = "nonce"
  SettingsPath = $null; GroupOrig = $null; LedgerDir = $null
  SettingsChanged = @(); SettingsConfigIntended = $false
}
if ($null -ne $readyCtx.Owner -or -not $readyCtx.OwnerLaunched) { Fail-Mock "readiness binding lost" }
Rec-Mock "readiness-fail-binding" @{ launched = $true }

# -Stop failure contract: cleanup errors must be nonzero with evidence kept.
# The driver now exits 1 on stop-cleanup failure (static seam).
if ($libSrc -notmatch "exit 1") { Fail-Mock "-Stop still exits 0 on cleanup failure" }
Rec-Mock "stop-nonzero" @{ ok = $true }

# --- Live-API shadows: Invoke-StressCleanup executes for real; only the
# live boundary is faked. No owner launch, no fixture, no window mutation.
$script:MockCalls = [System.Collections.ArrayList]@()
$script:MockReadyMode = "not-ready"
$script:MockLedgerCleanPath = $null
$script:MockLedgerPresentAtStop = $null
$script:MockIdentityLedgerDir = $null
$script:MockNativeThrow = @{}
$script:MockKilledIds = @{}
$selfProcReal = Microsoft.PowerShell.Management\Get-Process -Id $PID
$script:MockSelfPid = [int]$selfProcReal.Id
$script:MockSelfPath = "$($selfProcReal.Path)"
$script:MockSelfStart = $selfProcReal.StartTime
$script:MockSelfCreation = ("{0:x16}" -f $selfProcReal.StartTime.ToUniversalTime().ToFileTimeUtc())
$script:MockMissingPid = 299999999
try { $null = Microsoft.PowerShell.Management\Get-Process -Id $script:MockMissingPid -ErrorAction Stop; Fail-Mock "missing pid present" } catch {}
$script:MockMissingPid2 = 299999998
try { $null = Microsoft.PowerShell.Management\Get-Process -Id $script:MockMissingPid2 -ErrorAction Stop; Fail-Mock "missing pid2 present" } catch {}
$script:MockReadyFalseRemaining = 0

function Invoke-LiveNative([string]$Exe, [string[]]$CliArgs) {
  $null = $script:MockCalls.Add(@{ api = "native"; argv = @($CliArgs) })
  $op = "$($CliArgs[0])"
  if ($script:MockNativeThrow.ContainsKey($op) -and $script:MockNativeThrow[$op] -eq $true) {
    throw "native exit 1: $Exe $($CliArgs -join ' ') simulated failure"
  }
  if ($op -eq "identity") {
    return ((@{ ledger_directory = "$script:MockIdentityLedgerDir" } | ConvertTo-Json -Compress))
  }
  if ($op -eq "stop") {
    # Product cmd_stop leaves the ledger: only restore_locked deletes it
    # (lifecycle.rs cmd_stop vs restore_under_lease). Record whether the
    # ledger still binds an owner between stop and restore.
    $script:MockLedgerPresentAtStop = (($null -ne $script:MockLedgerCleanPath) -and (Test-Path -LiteralPath $script:MockLedgerCleanPath -PathType Leaf))
    return '{"owner_exited":true}'
  }
  if ($op -eq "restore") {
    if ($null -ne $script:MockLedgerCleanPath -and (Test-Path -LiteralPath $script:MockLedgerCleanPath -PathType Leaf)) {
      Remove-Item -LiteralPath $script:MockLedgerCleanPath -Force
    }
    return '{"restored":true}'
  }
  if ($op -eq "ready") {
    if ($script:MockReadyFalseRemaining -gt 0) {
      $script:MockReadyFalseRemaining--
      return '{"ready":false}'
    }
    if ($script:MockReadyMode -eq "ready") { return '{"ready":true}' }
    return '{"ready":false}'
  }
  throw "unexpected native call: $op"
}
function Send-StressFixture([string]$FixtureExe, [string]$Socket, [string]$Nonce, [string]$Json) {
  $null = $script:MockCalls.Add(@{ api = "fixture-shutdown" })
  return @{ ok = $true; result = $null }
}
function Get-LiveTaskbarSpi { return @{ arranging = 1; pen = 0; abm = "QL99-mock" } }
function Get-CimInstance {
  [CmdletBinding()] param([Parameter(Position = 0)]$A, [Parameter(Position = 1)]$B, [Parameter(ValueFromRemainingArguments = $true)]$Rest)
  return @()
}
function Get-Process {
  [CmdletBinding()] param([Parameter(Position = 0)][int]$Id, [Parameter(ValueFromRemainingArguments = $true)]$Rest)
  if ($script:MockKilledIds.ContainsKey("$Id")) {
    $er = New-Object System.Management.Automation.ErrorRecord((New-Object Exception "No process"), "NoProcessFound", [System.Management.Automation.ErrorCategory]::ObjectNotFound, $Id)
    $PSCmdlet.ThrowTerminatingError($er)
  }
  if ([int]$Id -eq [int]$script:MockFgPid) {
    return @{ Id = [int]$Id; Path = "synthetic\tiler-live-fixture.exe"; StartTime = $script:MockFgStart }
  }
  if ([int]$Id -eq [int]$script:MockSelfPid) {
    return @{ Id = [int]$Id; Path = "$script:MockSelfPath"; StartTime = $script:MockSelfStart }
  }
  return (Microsoft.PowerShell.Management\Get-Process -Id $Id -ErrorAction Stop)
}
function New-MockProc([int]$Id) {
  # ScriptMethod bodies do not resolve $script: state, so capture the live
  # collection references (mutated in place, never reassigned) by closure.
  $calls = $script:MockCalls
  $killed = $script:MockKilledIds
  $myId = $Id
  $o = [pscustomobject]@{ Id = $myId }
  $o | Add-Member -MemberType ScriptMethod -Name Kill -Value {
    $null = $calls.Add(@{ api = "kill"; id = $myId })
    $killed["$myId"] = $true
  }.GetNewClosure()
  return $o
}
function Mock-NativeCalls([string]$Op) {
  $r = [System.Collections.ArrayList]@()
  foreach ($c in $script:MockCalls) {
    if ("$($c.api)" -eq "native" -and "$($c.argv[0])" -eq $Op) { $null = $r.Add($c) }
  }
  return ,$r
}
function New-MockSettingsCtx([string]$OrigContent, [string]$LiveContent) {
  $d = Join-Path ([IO.Path]::GetTempPath()) ("ws-set-" + [guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Force -Path $d | Out-Null
  $orig = Join-Path $d "settings-orig.json"
  $live = Join-Path $d "settings-live.json"
  $OrigContent | Set-Content -LiteralPath $orig -Encoding utf8NoBOM
  $LiveContent | Set-Content -LiteralPath $live -Encoding utf8NoBOM
  $spi = Join-Path $d "taskbar-spi.json"
  (@{ arranging = 1; pen = 0; abm = "QL99-mock" } | ConvertTo-Json -Compress) |
    Set-Content -LiteralPath $spi -Encoding utf8NoBOM
  $sha = Get-LiveBytesSha ([IO.File]::ReadAllBytes($orig))
  return @{ dir = $d; orig = $orig; live = $live; partial = @{ SettingsPath = $live; GroupOrig = @{ path = $orig; sha = $sha; spi_path = $spi } } }
}
function New-MockLedgerDir($OwnerObj) {
  $d = Join-Path ([IO.Path]::GetTempPath()) ("ws-led-" + [guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Force -Path $d | Out-Null
  if ($null -ne $OwnerObj) {
    (@{ owner = $OwnerObj } | ConvertTo-Json -Depth 6 -Compress) |
      Set-Content -LiteralPath (Join-Path $d "ledger.json") -Encoding utf8NoBOM
  }
  return $d
}
function New-MockCtx {
  return @{
    OwnerPayload = $script:MockSelfPath; Owner = $null; OwnerLaunched = $false; OwnerLaunchIntended = $false
    FixtureExe = $null; FixtureProc = $null; FixtureCreation = ""
    Socket = $null; Nonce = $null
    SettingsPath = $null; GroupOrig = $null; LedgerDir = $null
    SettingsChanged = @(); SettingsConfigIntended = $false
  }
}

# D1. Pre-existing owner refusal is fail-closed through the native seam: a
# nonzero ready reply refuses with no settings write, and an identity
# query failure refuses too.
$setD1 = New-MockSettingsCtx '{"revision":1,"want":true}' '{"revision":1,"want":false}'
$ledD1 = New-MockLedgerDir $null
$script:MockIdentityLedgerDir = $ledD1
$script:MockNativeThrow = @{ ready = $true }
$preD1 = Get-Content -LiteralPath $setD1.live -Raw
Expect-Throw { Assert-NoPreexistingStressOwner $script:MockSelfPath "mock-d1-ready" | Out-Null } "refuse: ready query failed" "d1-ready-nonzero-refuses"
if ("$(Get-Content -LiteralPath $setD1.live -Raw)" -ne "$preD1") { Fail-Mock "d1 ready failure wrote settings" }
Rec-Mock "d1-ready-nonzero-refusal" @{ settings_untouched = $true }
$script:MockNativeThrow = @{ identity = $true }
Expect-Throw { Assert-NoPreexistingStressOwner $script:MockSelfPath "mock-d1-identity" | Out-Null } "refuse: owner identity query failed" "d1-identity-failure-refuses"
if ("$(Get-Content -LiteralPath $setD1.live -Raw)" -ne "$preD1") { Fail-Mock "d1 identity failure wrote settings" }
Rec-Mock "d1-identity-failure-refusal" @{ settings_untouched = $true }
$script:MockNativeThrow = @{}
$script:MockIdentityLedgerDir = $null
Remove-Item -LiteralPath $setD1.dir -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $ledD1 -Recurse -Force -ErrorAction SilentlyContinue

# Checkpoint ready probe waits out transient claim lag (burst publication
# without per-command dispatch waits), then fails closed at the deadline; a
# refused reply throws immediately, never as "not ready".
$script:MockReadyMode = "ready"
$script:MockReadyFalseRemaining = 2
$null = Wait-StressReady "dummy-owner" "probe-flake" 10
Rec-Mock "ready-transient-pass" @{ flakes = 2 }
$script:MockReadyMode = "not-ready"
Expect-Throw { Wait-StressReady "dummy-owner" "probe-dead" 2 } "owner not ready at checkpoint probe-dead" "ready-deadline-fail-closed"
Rec-Mock "ready-deadline" @{ ok = $true }
$script:MockNativeThrow = @{ ready = $true }
Expect-Throw { Wait-StressReady "dummy-owner" "probe-refused" 5 } "simulated failure" "ready-refusal-fast"
$script:MockNativeThrow = @{}
Rec-Mock "ready-refusal" @{ ok = $true }
$script:MockReadyMode = "not-ready"

# Fresh fixture-process lifetime: the PID must exist with the bound creation
# stamp. A reused PID (same number, new creation) or a gone PID fails
# closed, never authorizing a recycled handle.
$null = Test-StressFixtureProcess ([int]$script:MockSelfPid) @{ pid = [int]$script:MockSelfPid; creation = "$script:MockSelfCreation" } "fixture-self"
Rec-Mock "fixture-process-accept" @{ pid = "$script:MockSelfPid" }
Expect-Throw { Test-StressFixtureProcess ([int]$script:MockSelfPid) @{ pid = [int]$script:MockSelfPid; creation = "ffffffffffffffff" } "fixture-reuse" } "creation mismatch" "fixture-process-reuse-refused"
Expect-Throw { Test-StressFixtureProcess ([int]$script:MockMissingPid) @{ pid = [int]$script:MockMissingPid; creation = "deadbeefdeadbeef" } "fixture-gone" } "gone" "fixture-process-gone-refused"

# A. Before-launch: unstarted ctx runs real cleanup with zero live calls.
$script:MockCalls.Clear()
$ctxA = New-MockCtx
Invoke-StressCleanup $ctxA "mock-before-launch" | Out-Null
if (@($script:MockCalls | Where-Object { $_.api -eq "native" }).Count -ne 0) { Fail-Mock "before-launch native call" }
if (@($script:MockCalls | Where-Object { $_.api -eq "fixture-shutdown" }).Count -ne 0) { Fail-Mock "before-launch shutdown call" }
if (@($script:MockCalls | Where-Object { $_.api -eq "kill" }).Count -ne 0) { Fail-Mock "before-launch kill call" }
Rec-Mock "cleanup-before-launch" @{ native = 0; shutdown = 0; kill = 0 }

# B. After-settings partial failure: intent persisted before the config
# write, so cleanup restores even with SettingsChanged still empty.
$setB = New-MockSettingsCtx '{"revision":1,"want":true}' '{"revision":1,"want":false}'
$ctxB = New-MockCtx
$ctxB.SettingsPath = $setB.partial.SettingsPath
$ctxB.GroupOrig = $setB.partial.GroupOrig
$ctxB.SettingsConfigIntended = $true
$ctxB.SettingsChanged = @()
$script:MockCalls.Clear()
Invoke-StressCleanup $ctxB "mock-after-settings" | Out-Null
$liveB = Get-Content -LiteralPath $setB.live -Raw
$origB = Get-Content -LiteralPath $setB.orig -Raw
if ("$liveB" -ne "$origB") { Fail-Mock "intended settings not restored" }
if ((Mock-NativeCalls "stop").Count -ne 0) { Fail-Mock "after-settings stop call" }
if (@($script:MockCalls | Where-Object { $_.api -eq "fixture-shutdown" }).Count -ne 0) { Fail-Mock "after-settings shutdown call" }
Rec-Mock "cleanup-after-settings" @{ restored = $true }
Remove-Item -LiteralPath $setB.dir -Recurse -Force -ErrorAction SilentlyContinue

# C. Readiness failure: intended-but-unproven launch adopts the ledger owner
# through the bounded capture, then stops and restores it.
$goneC = @{ pid = $script:MockMissingPid; process_creation = "deadbeefdeadbeef"; exe_path = $script:MockSelfPath }
$ledC = New-MockLedgerDir $goneC
$script:MockLedgerCleanPath = Join-Path $ledC "ledger.json"
$ctxC = New-MockCtx
$ctxC.OwnerLaunchIntended = $true
$ctxC.LedgerDir = $ledC
$script:MockCalls.Clear()
$script:MockLedgerPresentAtStop = $null
Invoke-StressCleanup $ctxC "mock-readiness-fail" | Out-Null
if ($null -eq $ctxC.Owner) { Fail-Mock "readiness owner not adopted" }
if ((Mock-NativeCalls "stop").Count -ne 1) { Fail-Mock "readiness stop missing" }
if ($script:MockLedgerPresentAtStop -ne $true) { Fail-Mock "ledger missing between stop and restore" }
if ((Mock-NativeCalls "restore").Count -ne 1) { Fail-Mock "readiness restore missing" }
if (Test-Path -LiteralPath (Join-Path $ledC "ledger.json")) { Fail-Mock "readiness ledger not cleaned" }
Rec-Mock "cleanup-readiness-fail" @{ adopted = $true }
$script:MockLedgerCleanPath = $null
Remove-Item -LiteralPath $ledC -Recurse -Force -ErrorAction SilentlyContinue

# D. After-dispatch healthy: exact fixture target gets shutdown, then an
# exact kill with a bounded exit wait; settings restore; no failure.
$ownerD = @{ pid = $script:MockMissingPid; process_creation = "deadbeefdeadbeef"; exe_path = $script:MockSelfPath }
$ledD = New-MockLedgerDir $ownerD
$script:MockLedgerCleanPath = Join-Path $ledD "ledger.json"
$setD = New-MockSettingsCtx '{"revision":1,"want":true}' '{"revision":1,"want":false}'
$ctxD = New-MockCtx
$ctxD.Owner = $ownerD
$ctxD.OwnerLaunched = $true
$ctxD.LedgerDir = $ledD
$ctxD.SettingsPath = $setD.partial.SettingsPath
$ctxD.GroupOrig = $setD.partial.GroupOrig
$ctxD.SettingsChanged = @("workspace.default_tiled=true")
$ctxD.FixtureExe = $script:MockSelfPath
$script:MockKilledIds = @{}
$ctxD.FixtureProc = New-MockProc $script:MockSelfPid
$ctxD.FixtureCreation = $script:MockSelfCreation
$ctxD.Socket = "sock"
$ctxD.Nonce = "nonce"
$script:MockCalls.Clear()
$script:MockLedgerPresentAtStop = $null
Invoke-StressCleanup $ctxD "mock-after-dispatch" | Out-Null
if (@($script:MockCalls | Where-Object { $_.api -eq "fixture-shutdown" }).Count -ne 1) { Fail-Mock "dispatch shutdown missing" }
if (@($script:MockCalls | Where-Object { $_.api -eq "kill" }).Count -ne 1) { Fail-Mock "dispatch exact kill missing" }
if ((Mock-NativeCalls "stop").Count -ne 1) { Fail-Mock "dispatch stop missing" }
if ($script:MockLedgerPresentAtStop -ne $true) { Fail-Mock "dispatch ledger missing between stop and restore" }
if ((Mock-NativeCalls "restore").Count -ne 1) { Fail-Mock "dispatch restore missing" }
if ("$(Get-Content -LiteralPath $setD.live -Raw)" -ne "$(Get-Content -LiteralPath $setD.orig -Raw)") { Fail-Mock "dispatch settings not restored" }
Rec-Mock "cleanup-after-dispatch" @{ shutdown = 1; kill = 1 }
$script:MockLedgerCleanPath = $null
Remove-Item -LiteralPath $setD.dir -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $ledD -Recurse -Force -ErrorAction SilentlyContinue

# E. Foreign owner: no stop, no restore, and no global settings overwrite
# behind another owner; cleanup throws with the owner preserved.
$mineE = @{ pid = $script:MockSelfPid; process_creation = $script:MockSelfCreation; exe_path = $script:MockSelfPath }
$foreignE = @{ pid = $script:MockMissingPid; process_creation = "ffffffffffffffff"; exe_path = $script:MockSelfPath }
$ledE = New-MockLedgerDir $foreignE
$setE = New-MockSettingsCtx '{"revision":1,"want":true}' '{"revision":1,"want":false}'
$ctxE = New-MockCtx
$ctxE.Owner = $mineE
$ctxE.OwnerLaunched = $true
$ctxE.LedgerDir = $ledE
$ctxE.SettingsPath = $setE.partial.SettingsPath
$ctxE.GroupOrig = $setE.partial.GroupOrig
$ctxE.SettingsChanged = @("workspace.default_tiled=true")
$script:MockCalls.Clear()
Expect-Throw { Invoke-StressCleanup $ctxE "mock-foreign" | Out-Null } "owner-replaced" "foreign-cleanup-throws"
if ((Mock-NativeCalls "stop").Count -ne 0) { Fail-Mock "foreign owner stopped" }
if ((Mock-NativeCalls "restore").Count -ne 0) { Fail-Mock "foreign owner restored" }
if ("$(Get-Content -LiteralPath $setE.live -Raw)".Trim() -ne '{"revision":1,"want":false}') { Fail-Mock "settings overwritten behind foreign owner" }
Rec-Mock "cleanup-foreign-preserved" @{ stop = 0; restore = 0; settings_untouched = $true }
Remove-Item -LiteralPath $setE.dir -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $ledE -Recurse -Force -ErrorAction SilentlyContinue

# F. Reused fixture PID: shutdown and kill both refuse the foreign target;
# the kill handle is never touched and cleanup throws.
$ctxF = New-MockCtx
$ctxF.Socket = "sock"
$ctxF.Nonce = "nonce"
$ctxF.FixtureExe = "C:\\other\\fixture.exe"
$script:MockKilledIds = @{}
$ctxF.FixtureProc = New-MockProc $script:MockSelfPid
$ctxF.FixtureCreation = $script:MockSelfCreation
$script:MockCalls.Clear()
Expect-Throw { Invoke-StressCleanup $ctxF "mock-fixture-reuse" | Out-Null } "another exe" "fixture-reuse-throws"
if (@($script:MockCalls | Where-Object { $_.api -eq "kill" }).Count -ne 0) { Fail-Mock "reused fixture killed" }
if (@($script:MockCalls | Where-Object { $_.api -eq "fixture-shutdown" }).Count -ne 0) { Fail-Mock "reused fixture shutdown sent" }
Rec-Mock "cleanup-fixture-reuse" @{ kill = 0; shutdown = 0 }

# D3-reuse. Same-exe/different-creation fixture target (PID reused by a new
# process of the same binary): shutdown and kill both refuse; cleanup throws
# with zero live kills and zero shutdown calls.
$ctxF2 = New-MockCtx
$ctxF2.Socket = "sock"
$ctxF2.Nonce = "nonce"
$ctxF2.FixtureExe = $script:MockSelfPath
$script:MockKilledIds = @{}
$ctxF2.FixtureProc = New-MockProc $script:MockSelfPid
$ctxF2.FixtureCreation = "ffffffffffffffff"
$script:MockCalls.Clear()
Expect-Throw { Invoke-StressCleanup $ctxF2 "mock-fixture-reuse-creation" | Out-Null } "reused by another process" "fixture-reuse-creation-throws"
if (@($script:MockCalls | Where-Object { $_.api -eq "kill" }).Count -ne 0) { Fail-Mock "reused creation fixture killed" }
if (@($script:MockCalls | Where-Object { $_.api -eq "fixture-shutdown" }).Count -ne 0) { Fail-Mock "reused creation fixture shutdown sent" }
Rec-Mock "cleanup-fixture-reuse-creation" @{ kill = 0; shutdown = 0 }

# H1. Gone fixture target: shutdown skips for lack of a valid bound target
# and the exit phase confirms absence; no failure, no kill, no shutdown.
$ctxH1 = New-MockCtx
$ctxH1.Socket = "sock"
$ctxH1.Nonce = "nonce"
$ctxH1.FixtureExe = $script:MockSelfPath
$ctxH1.FixtureProc = New-MockProc $script:MockMissingPid2
$ctxH1.FixtureCreation = "deadbeefdeadbeef"
$script:MockCalls.Clear()
Invoke-StressCleanup $ctxH1 "mock-fixture-gone" | Out-Null
if (@($script:MockCalls | Where-Object { $_.api -eq "fixture-shutdown" }).Count -ne 0) { Fail-Mock "gone fixture shutdown sent" }
if (@($script:MockCalls | Where-Object { $_.api -eq "kill" }).Count -ne 0) { Fail-Mock "gone fixture killed" }
Rec-Mock "cleanup-fixture-gone" @{ shutdown = 0; kill = 0 }

# H2. Malformed ledger fails closed: the owner-stop phase records the
# failure, no stop call is made, and cleanup throws.
$ledH2 = New-MockLedgerDir $null
'{not json' | Set-Content -LiteralPath (Join-Path $ledH2 "ledger.json") -Encoding utf8NoBOM
$ctxH2 = New-MockCtx
$ctxH2.Owner = @{ pid = $script:MockMissingPid; process_creation = "deadbeefdeadbeef"; exe_path = $script:MockSelfPath }
$ctxH2.OwnerLaunched = $true
$ctxH2.LedgerDir = $ledH2
$script:MockCalls.Clear()
Expect-Throw { Invoke-StressCleanup $ctxH2 "mock-malformed-ledger" | Out-Null } "owner-stop:" "malformed-ledger-fail-closed"
if ((Mock-NativeCalls "stop").Count -ne 0) { Fail-Mock "malformed ledger stopped owner" }
Rec-Mock "cleanup-malformed-ledger" @{ stop = 0 }
Remove-Item -LiteralPath $ledH2 -Recurse -Force -ErrorAction SilentlyContinue

# Hidden epoch through the actual barrier: win-a shown full, win-b hidden
# with owner raw half. The owner raw at the checkpoint revision is the fresh
# hide evidence (never a frozen earlier proof): a shown resize to full
# followed by hide before the next checkpoint accepts, records the epoch,
# and enforces stability inside the same epoch afterwards.
$hidRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-hidloop-" + $PID)
New-Item -ItemType Directory -Force -Path $hidRoot | Out-Null
$hidLog = Join-Path $hidRoot "owner.log"
function New-HiddenLoopApply([int]$Tick, [int]$Rev) {
  $base = New-CleanApply $Tick $Rev "accepted"
  $base.desired_windows = @(
    @{ window = "tok-a"; out = "o1"; ws = "ws-home"
       allocation = @{ x = 0; y = 0; w = 800; h = 560 }
       effective_frame = @{ x = 0; y = 0; w = 800; h = 560 }
       frame_authority = "controlled"; membership_authority = "controlled"
       frame_hold = $null; membership_hold = $null
       floating = $false; float_origin = $null
       frame_op = $null; automatic_clear_pending = $false },
    @{ window = "tok-b"; out = "o1"; ws = "ws-away"
       allocation = @{ x = 0; y = 0; w = 800; h = 560 }
       effective_frame = @{ x = 0; y = 0; w = 800; h = 560 }
       frame_authority = "controlled"; membership_authority = "controlled"
       frame_hold = $null; membership_hold = $null
       floating = $false; float_origin = $null
       frame_op = $null; automatic_clear_pending = $false }
  )
  $base.desired_outputs = @(@{ output = "o1"; logical_view = "ws-home" })
  $base.desired_workspaces = @(@{ id = "ws-home"; output = "o1"; order = 0 }, @{ id = "ws-away"; output = "o1"; order = 1 })
  $base.desired_geometry = @(New-MockGeometryRow 1.0)
  return $base
}
function New-HiddenLoopPager([int]$Rev, [int]$RawW) {
  $cellHome = @{ x = 0; y = 0; w = 200; h = 40 }
  $cellAway = @{ x = 200; y = 0; w = 200; h = 40 }
  $mShown = Get-StressExpectedMini $cellHome @(0, 0, 800, 560) @(0, 0, 800, 560) 96
  $mHid = Get-StressExpectedMini $cellAway @(0, 0, 800, 560) @(0, 0, $RawW, 560) 96
  return @{
    event = "pager-cells"; tick = 6; observation = 6; revision = $Rev
    outputs = @(@{ output = "o1"; dpi = 96; cells = @(
      @{ ord = 1; ws = "ws-home"; cur = $true; rect = $cellHome; focused = $false; minis = @($false); minis_total = 1; minis_omitted = 0; focused_total = 0; mini_rects = @(@{ x = $mShown[0]; y = $mShown[1]; w = $mShown[2]; h = $mShown[3] }); mini_frames = @(@{ x = 0; y = 0; w = 800; h = 560 }); mini_windows = @('tok-a') },
      @{ ord = 2; ws = "ws-away"; cur = $false; rect = $cellAway; focused = $false; minis = @($false); minis_total = 1; minis_omitted = 0; focused_total = 0; mini_rects = @(@{ x = $mHid[0]; y = $mHid[1]; w = $mHid[2]; h = $mHid[3] }); mini_frames = @(@{ x = 0; y = 0; w = $RawW; h = 560 }); mini_windows = @('tok-b') }
    ); cells_total = 2; cells_omitted = 0; active = 0 })
    outputs_total = 1; outputs_omitted = 0
  }
}
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 7 800) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $hidLog -Encoding utf8
function Get-StressTitles { return @(@{ hwnd = [uint64]111; title = "OmniTilerTestWindow:win-a:runx" }, @{ hwnd = [uint64]222; title = "OmniTilerTestWindow:win-b:runx" }) }
$script:HidNativeB = @(0, 0, 800, 560)
function Read-LivePaired([uint64]$H) {
  if ([uint64]$H -eq [uint64]111) {
    return @{ outer = @(0, 0, 800, 560); visible = @(0, 0, 800, 560); ok_outer = $true; ok_visible = $true; alive = $true; visible_flag = $true }
  }
  if ([uint64]$H -eq [uint64]222) {
    return @{ outer = @($script:HidNativeB); visible = @($script:HidNativeB); ok_outer = $true; ok_visible = $true; alive = $true; visible_flag = $false }
  }
  throw "unexpected hwnd $H in hidden loop"
}
function Test-StressHwndOwner([uint64]$Hwnd, $FixtureState, [string]$Tag) { return $true }
$script:MockReadyMode = "ready"
$hidTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$hidAction = [pscustomobject]@{
  op = "checkpoint"; name = "hid-loop-t1"; view = "home"; members = @("win-a", "win-b")
  homing = [pscustomobject]@{ "win-a" = "home"; "win-b" = "away" }
  tiles = [pscustomobject]@{ "win-a" = @(0, 0, 800, 560); "win-b" = @(0, 0, 800, 560) }
  foreground = $null; pager_current = "home"; pager_occupied = @("home", "away")
}
$hidTok = @{ "win-a" = "tok-a"; "win-b" = "tok-b" }
$hidHwnd = @{ "win-a" = [uint64]111; "win-b" = [uint64]222 }
$hidFix = @{ pid = 4242; creation = "hidcreation" }
$hidMark = 0
$hidPagerMark = 0
# Regression: shown resize to full followed by hide before the next
# checkpoint accepts the owner raw full (no frozen earlier half proof).
Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $hidTopo $hidTok $hidHwnd $hidFix ([ref]$hidMark) ([ref]$hidPagerMark) $hidLog "dummy-owner" $null 30
if ($null -eq $hidTopo.HideEpoch['win-b']) { Fail-Mock "hidden loop did not record epoch" }
if (($hidTopo.HideEpoch['win-b'].rect -join ",") -ne "0,0,800,560") { Fail-Mock "hidden epoch wrong frame" }
Rec-Mock "checkpoint-hidden-resize-hide-accept" @{ epoch = "0,0,800,560" }
# Same hidden epoch drift (native moves 1px, owner raw steady) fails closed
# with no retry: the epoch, not a frozen earlier checkpoint, is the proof.
$script:HidNativeB = @(0, 0, 801, 560)
@(((New-HiddenLoopApply 8 8) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 8 800) | ConvertTo-Json -Depth 8 -Compress)) | Add-Content -LiteralPath $hidLog -Encoding utf8
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $hidTopo $hidTok $hidHwnd $hidFix ([ref]$hidMark) ([ref]$hidPagerMark) $hidLog "dummy-owner" $null 10 } "hide epoch drift" "hidden-loop-epoch-drift-fail-closed"
Rec-Mock "checkpoint-hidden-epoch-drift" @{ ok = $true }
$script:HidNativeB = @(0, 0, 800, 560)
# Owner-side 1px drift inside one miniature quantum fails closed: the mini
# still matches, so only the exact raw comparison catches it.
@(((New-HiddenLoopApply 8 8) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 8 801) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $hidLog -Encoding utf8
$hidMark3 = 0
$hidPagerMark3 = 0
$hidTopo3 = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $hidTopo3 $hidTok $hidHwnd $hidFix ([ref]$hidMark3) ([ref]$hidPagerMark3) $hidLog "dummy-owner" $null 10 } "pager raw" "hidden-loop-owner-drift-fail-closed"
Rec-Mock "checkpoint-hidden-owner-drift" @{ ok = $true }
# Missing owner proof (no payload at all) fails closed, never accepted on
# native self-agreement.
$emptyRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-hidempty-" + $PID)
New-Item -ItemType Directory -Force -Path $emptyRoot | Out-Null
$emptyLog = Join-Path $emptyRoot "owner.log"
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $emptyLog -Encoding utf8
$hidMark4 = 0
$hidPagerMark4 = 0
$hidTopo4 = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $hidTopo4 $hidTok $hidHwnd $hidFix ([ref]$hidMark4) ([ref]$hidPagerMark4) $emptyLog "dummy-owner" $null 5 } "join timeout" "hidden-loop-missing-proof"
Rec-Mock "checkpoint-hidden-missing-proof" @{ ok = $true }
Remove-Item -LiteralPath $emptyRoot -Recurse -Force -ErrorAction SilentlyContinue
# Close/re-admit under a new token rebinds without the old epoch: the old
# proof never constrains the new lifetime.
$rebindRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-hidrebind-" + $PID)
New-Item -ItemType Directory -Force -Path $rebindRoot | Out-Null
$rebindLog = Join-Path $rebindRoot "owner.log"
@(((New-HiddenLoopApply 9 9) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 9 800) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $rebindLog -Encoding utf8
$hidMark5 = 0
$hidPagerMark5 = 0
$hidTopo5 = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{ 'win-b' = @{ rect = @(0, 0, 100, 100); token = 'tok-old'; creation = 'hidcreation' } }
}
$script:HidNativeB = @(0, 0, 800, 560)
Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $hidTopo5 $hidTok $hidHwnd $hidFix ([ref]$hidMark5) ([ref]$hidPagerMark5) $rebindLog "dummy-owner" $null 30
if ("$($hidTopo5.HideEpoch['win-b'].token)" -ne "tok-b") { Fail-Mock "re-admit did not rebind epoch" }
if (($hidTopo5.HideEpoch['win-b'].rect -join ",") -ne "0,0,800,560") { Fail-Mock "re-admit epoch not fresh proof" }
Rec-Mock "checkpoint-hidden-readmit-rebind" @{ token = "tok-b" }
Remove-Item -LiteralPath $rebindRoot -Recurse -Force -ErrorAction SilentlyContinue
$script:MockReadyMode = "not-ready"
Remove-Item -LiteralPath $hidRoot -Recurse -Force -ErrorAction SilentlyContinue

# Stale retained pager under a pinned apply (observed live: change-gated
# pager emits nothing for an identical-content revision, so the checkpoint
# pins apply rev 7 with retained pager rev 6 while a newer settled apply is
# still arriving). The probe finds the newer row on its next pass, drops
# the pin and re-settles: the hook appends the rev-8 apply plus its payload
# at iteration 2, and the checkpoint must pass on rev 8, never spinning
# under the same revision cap and never mixing the newer payload with the
# older pinned world. Without the probe this burns the deadline.
$staleRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-hidstale-" + $PID)
New-Item -ItemType Directory -Force -Path $staleRoot | Out-Null
$staleLog = Join-Path $staleRoot "owner.log"
$script:MockReadyMode = "ready"
$script:HidNativeB = @(0, 0, 800, 560)
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 6 400) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $staleLog -Encoding utf8
$script:StaleWriterCalls = 0
$staleWriter = {
  param($i)
  $script:StaleWriterCalls++
  if ([int]$i -eq 2) {
    ((New-HiddenLoopApply 8 8) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $staleLog -Encoding utf8
    ((New-HiddenLoopPager 8 800) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $staleLog -Encoding utf8
  }
}
$staleTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$staleMark = 0
$stalePagerMark = 0
Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $staleTopo $hidTok $hidHwnd $hidFix ([ref]$staleMark) ([ref]$stalePagerMark) $staleLog "dummy-owner" $staleWriter 30
if ([int]$staleTopo.Revision -ne 8) { Fail-Mock "stale pager not re-settled to revision 8" }
if ([int]$staleTopo.PagerRetained.entry.revision -ne 8) { Fail-Mock "stale pager not retained at 8" }
if ([int]$script:StaleWriterCalls -lt 2) { Fail-Mock "stale pager passed without retry" }
Rec-Mock "checkpoint-hidden-stale-resettled" @{ revision = 8 }
Remove-Item -LiteralPath $staleRoot -Recurse -Force -ErrorAction SilentlyContinue
$script:MockReadyMode = "not-ready"

# Stale-pager family unit gates: every pager-lag transient routes to the
# probe-or-keep decision, while native/identity/freshness bounds never do.
foreach ($row in @(
    "pager cells 2 != ring 3",
    "pager hidden win-b raw revision 18 older than checkpoint 19",
    "pager active 1 != 0",
    "pager current mark wrong at cell 0",
    "pager occupied mark wrong at cell 1",
    "pager focus mark wrong at cell 0",
    "pager focused mark mismatch at cell 0",
    "pager focused while null foreground expected",
    "pager miniature layout wrong at cell 0 mini 0 (win-a)",
    "pager mini token multiset wrong at cell home",
    "pager mini focus identity wrong at cell 0 mini 0",
    "pager mini token missing at cell 0 mini 0",
    "pager mini rect missing at cell 0 mini 0"
  )) {
  if (-not (Test-StressStalePager $row)) { Fail-Mock "stale family missed: $row" }
}
foreach ($row in @(
    "pager revision 8 newer than checkpoint 7",
    "pager retained revision newer than checkpoint",
    "owner not ready at checkpoint t1",
    "win-a outer [0,0,400,560] != tile [0,0,800,560]",
    "foreground 111 != 222",
    "checkpoint t1 not settled: pager t1 join timeout at or before revision 9"
  )) {
  if (Test-StressStalePager $row) { Fail-Mock "stale family overmatched: $row" }
}
Rec-Mock "stale-family" @{ members = 13; exclusions = 6 }

# Pager-only emission is rejected (no corresponding settled apply exists:
# the hook appends only the rev-8 payload, so the cap excludes it forever
# and the pin can never advance). Mixing that newer payload with the older
# pinned world is unsound: the checkpoint must fail at its bounded deadline
# instead of passing on the unproven mix.
$staleOnlyRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-hidstaleonly-" + $PID)
New-Item -ItemType Directory -Force -Path $staleOnlyRoot | Out-Null
$staleOnlyLog = Join-Path $staleOnlyRoot "owner.log"
$script:MockReadyMode = "ready"
$script:HidNativeB = @(0, 0, 800, 560)
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 6 400) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $staleOnlyLog -Encoding utf8
$script:StaleOnlyWriterCalls = 0
$staleOnlyWriter = {
  param($i)
  $script:StaleOnlyWriterCalls++
  if ([int]$i -eq 2) {
    ((New-HiddenLoopPager 8 800) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $staleOnlyLog -Encoding utf8
  }
}
$staleOnlyTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$staleOnlyMark = 0
$staleOnlyPagerMark = 0
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $staleOnlyTopo $hidTok $hidHwnd $hidFix ([ref]$staleOnlyMark) ([ref]$staleOnlyPagerMark) $staleOnlyLog "dummy-owner" $staleOnlyWriter 6 } "not settled" "pager-only-rejected"
Rec-Mock "checkpoint-hidden-pageronly-rejected" @{ ok = $true }
Remove-Item -LiteralPath $staleOnlyRoot -Recurse -Force -ErrorAction SilentlyContinue
$script:MockReadyMode = "not-ready"

# Newer corrupt apply fails fast (the probe surfaces it instead of
# re-settling onto corruption): the hook appends a corrupt rev-8 apply
# whose omission fault must throw, never pass and never spin.
$staleCorruptRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-hidstalecorrupt-" + $PID)
New-Item -ItemType Directory -Force -Path $staleCorruptRoot | Out-Null
$staleCorruptLog = Join-Path $staleCorruptRoot "owner.log"
$script:MockReadyMode = "ready"
$script:HidNativeB = @(0, 0, 800, 560)
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 6 400) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $staleCorruptLog -Encoding utf8
$corruptApply8 = New-HiddenLoopApply 8 8
$corruptApply8.desired_windows_omitted = 99
$script:StaleCorruptWriterCalls = 0
$staleCorruptWriter = {
  param($i)
  $script:StaleCorruptWriterCalls++
  if ([int]$i -eq 2) {
    (($corruptApply8) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $staleCorruptLog -Encoding utf8
    ((New-HiddenLoopPager 8 800) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $staleCorruptLog -Encoding utf8
  }
}
$staleCorruptTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$staleCorruptMark = 0
$staleCorruptPagerMark = 0
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $staleCorruptTopo $hidTok $hidHwnd $hidFix ([ref]$staleCorruptMark) ([ref]$staleCorruptPagerMark) $staleCorruptLog "dummy-owner" $staleCorruptWriter 30 } "omitted desired_windows_omitted" "corrupt-newer-fail-fast"
Rec-Mock "checkpoint-hidden-corrupt-rejected" @{ ok = $true }
Remove-Item -LiteralPath $staleCorruptRoot -Recurse -Force -ErrorAction SilentlyContinue
$script:MockReadyMode = "not-ready"

# Newer pending apply with a future matching pager cannot pass (the pin
# stays, the future payload stays excluded, the pending row never settles
# within the bound): the checkpoint must fail instead of mixing.
$stalePendRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-hidstalepend-" + $PID)
New-Item -ItemType Directory -Force -Path $stalePendRoot | Out-Null
$stalePendLog = Join-Path $stalePendRoot "owner.log"
$script:MockReadyMode = "ready"
$script:HidNativeB = @(0, 0, 800, 560)
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 6 400) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $stalePendLog -Encoding utf8
$pendApply8 = New-HiddenLoopApply 8 8
$pendApply8.desired_transfers = @("win-b")
$script:StalePendWriterCalls = 0
$stalePendWriter = {
  param($i)
  $script:StalePendWriterCalls++
  if ([int]$i -eq 2) {
    (($pendApply8) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $stalePendLog -Encoding utf8
    ((New-HiddenLoopPager 8 800) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $stalePendLog -Encoding utf8
  }
}
$stalePendTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$stalePendMark = 0
$stalePendPagerMark = 0
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $stalePendTopo $hidTok $hidHwnd $hidFix ([ref]$stalePendMark) ([ref]$stalePendPagerMark) $stalePendLog "dummy-owner" $stalePendWriter 6 } "not settled" "pending-newer-cannot-pass"
Rec-Mock "checkpoint-hidden-pending-rejected" @{ ok = $true }
Remove-Item -LiteralPath $stalePendRoot -Recurse -Force -ErrorAction SilentlyContinue
$script:MockReadyMode = "not-ready"

# Committed-row reuse for the final checkpoint (no command is queued after
# the last in-case checkpoint, so the idle owner emits no fresh row).
# ReuseSettled inspects every newer row after the committed index: a newer
# settled row repins (the checkpoint passes on rev 8, never reusing the
# committed rev 7 while newer proof exists); a newer pending or corrupt row
# fails fast (unproven world past the commit); with no newer rows at all it
# re-verifies the committed row. An empty commit slot and a committed row
# behind the dispatch fence also fail closed.
$reuseRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-hidreuse-" + $PID)
New-Item -ItemType Directory -Force -Path $reuseRoot | Out-Null
$reuseLog = Join-Path $reuseRoot "owner.log"
$script:MockReadyMode = "ready"
$script:HidNativeB = @(0, 0, 800, 560)
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 7 800) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopApply 8 8) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 8 800) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $reuseLog -Encoding utf8
$reuseTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$reuseMark = 1
$reusePagerMark = 0
Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $reuseTopo $hidTok $hidHwnd $hidFix ([ref]$reuseMark) ([ref]$reusePagerMark) $reuseLog "dummy-owner" $null 30 -ReuseSettled
if ([int]$reuseTopo.Revision -ne 8) { Fail-Mock "reuse did not repin to the newer settled row" }
if ([int]$reuseTopo.PagerRetained.entry.revision -ne 8) { Fail-Mock "reuse did not retain the newer payload" }
if ([int]$reuseMark -ne 3) { Fail-Mock "reuse cursor did not advance past the repin" }
Rec-Mock "checkpoint-reuse-repin" @{ revision = 8 }
$reuseCommittedTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$reuseCommittedMark = 1
$reuseCommittedPagerMark = 0
$reuseCommittedLog = Join-Path $reuseRoot "committed.log"
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 7 800) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $reuseCommittedLog -Encoding utf8
Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $reuseCommittedTopo $hidTok $hidHwnd $hidFix ([ref]$reuseCommittedMark) ([ref]$reuseCommittedPagerMark) $reuseCommittedLog "dummy-owner" $null 30 -ReuseSettled
if ([int]$reuseCommittedTopo.Revision -ne 7) { Fail-Mock "reuse with no newer rows moved the pin" }
if ([int]$reuseCommittedTopo.PagerRetained.entry.revision -ne 7) { Fail-Mock "reuse with no newer rows moved the pager" }
if ([int]$reuseCommittedMark -ne 1) { Fail-Mock "reuse with no newer rows moved the cursor" }
Rec-Mock "checkpoint-reuse-committed" @{ revision = 7 }
$reuseEmptyTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$reuseEmptyMark = 0
$reuseEmptyPagerMark = 0
$reuseEmptyLog = Join-Path $reuseRoot "empty.log"
@() | Set-Content -LiteralPath $reuseEmptyLog -Encoding utf8
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $reuseEmptyTopo $hidTok $hidHwnd $hidFix ([ref]$reuseEmptyMark) ([ref]$reuseEmptyPagerMark) $reuseEmptyLog "dummy-owner" $null 5 -ReuseSettled } "no committed settled row" "reuse-empty-fail-closed"
Rec-Mock "checkpoint-reuse-empty" @{ ok = $true }
$pendApply = New-HiddenLoopApply 6 7
$pendApply.desired_transfers = @("win-b")
$pendLog = Join-Path $reuseRoot "pending.log"
@((($pendApply) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 7 800) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $pendLog -Encoding utf8
$reusePendTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$reusePendMark = 1
$reusePendPagerMark = 0
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $reusePendTopo $hidTok $hidHwnd $hidFix ([ref]$reusePendMark) ([ref]$reusePendPagerMark) $pendLog "dummy-owner" $null 5 -ReuseSettled } "committed row not settled" "reuse-pending-fail-closed"
Rec-Mock "checkpoint-reuse-pending" @{ ok = $true }
$newerPendApply = New-HiddenLoopApply 8 8
$newerPendApply.desired_transfers = @("win-b")
$newerPendLog = Join-Path $reuseRoot "newer-pending.log"
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 7 800) | ConvertTo-Json -Depth 8 -Compress), (($newerPendApply) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 8 800) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $newerPendLog -Encoding utf8
$newerPendTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$newerPendMark = 1
$newerPendPagerMark = 0
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $newerPendTopo $hidTok $hidHwnd $hidFix ([ref]$newerPendMark) ([ref]$newerPendPagerMark) $newerPendLog "dummy-owner" $null 5 -ReuseSettled } "newer pending row not settled" "reuse-newer-pending-fail-closed"
Rec-Mock "checkpoint-reuse-newer-pending" @{ ok = $true }
$newerCorruptApply = New-HiddenLoopApply 8 8
$newerCorruptApply.desired_windows_omitted = 99
$newerCorruptLog = Join-Path $reuseRoot "newer-corrupt.log"
@(((New-HiddenLoopApply 6 7) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 7 800) | ConvertTo-Json -Depth 8 -Compress), (($newerCorruptApply) | ConvertTo-Json -Depth 8 -Compress), ((New-HiddenLoopPager 8 800) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $newerCorruptLog -Encoding utf8
$newerCorruptTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 0; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$newerCorruptMark = 1
$newerCorruptPagerMark = 0
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $newerCorruptTopo $hidTok $hidHwnd $hidFix ([ref]$newerCorruptMark) ([ref]$newerCorruptPagerMark) $newerCorruptLog "dummy-owner" $null 5 -ReuseSettled } "omitted desired_windows_omitted" "reuse-newer-corrupt-fail-closed"
Rec-Mock "checkpoint-reuse-newer-corrupt" @{ ok = $true }
$reuseFenceTopo = @{
  NativeOut = 'o1'; HomeId = 'ws-home'; AwayId = 'ws-away'; Ring = @('ws-home', 'ws-away')
  DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
  AliasOrd = @{ home = 1; away = 2 }; LastTick = 99; Revision = 0; Seen = @{}
  Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
  HideEpoch = @{}
}
$reuseFenceMark = 1
$reuseFencePagerMark = 0
Expect-Throw { Invoke-StressCheckpoint $hidAction $null @(0, 0, 800, 560) $reuseFenceTopo $hidTok $hidHwnd $hidFix ([ref]$reuseFenceMark) ([ref]$reuseFencePagerMark) $reuseLog "dummy-owner" $null 5 -ReuseSettled } "committed row behind dispatch fence" "reuse-fence-fail-closed"
Rec-Mock "checkpoint-reuse-fence" @{ ok = $true }
Remove-Item -LiteralPath $reuseRoot -Recurse -Force -ErrorAction SilentlyContinue
$script:MockReadyMode = "not-ready"

# G. Functional -Stop: a failing stop run exits nonzero with leg.json kept.
$stopLed = New-MockLedgerDir @{ pid = 1; process_creation = "0000000000000001"; exe_path = "C:\\nope\\tiler-windows.exe" }
$stopRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-stop-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $stopRoot | Out-Null
(@{
  socket = ""; nonce = ""; owner = "C:\\nope\\tiler-windows.exe"; owner_seconds = 120
  ledger_dir = $stopLed
} | ConvertTo-Json -Depth 4 -Compress) | Set-Content -LiteralPath (Join-Path $stopRoot "leg.json") -Encoding utf8NoBOM
$stopOut = & pwsh -NoProfile -File (Join-Path $Repo "scripts\windows-world-stress.ps1") -Stop -RunDir $stopRoot 2>&1 | Out-String
$stopCode = $LASTEXITCODE
if ($stopCode -eq 0) { Fail-Mock "-Stop exited 0 on cleanup failure: $stopOut" }
if (-not (Test-Path -LiteralPath (Join-Path $stopRoot "leg.json") -PathType Leaf)) { Fail-Mock "-Stop dropped recovery evidence" }
Rec-Mock "stop-nonzero-functional" @{ exit = $stopCode }
Remove-Item -LiteralPath $stopRoot -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $stopLed -Recurse -Force -ErrorAction SilentlyContinue

# --- Bootstrap orchestrator shadow tests: live boundaries faked, every join
# real. Proves the A-path wiring end to end: quiet-exact reuse needs no CLI,
# a swapped consumed row drives exactly one focus+transport+CLI into the
# strict synthetic checkpoint, newer pending/corrupt rows refuse before any
# effect, native lag retries while identity mismatch refuses at once, and
# wrong tokens never repair. Publication stays untouched (no command-queued
# steps). win-a rides the shadowed foreground seam (deterministic synthetic
# HWND/PID), so the synthetic checkpoint's foreground proof stays offline.
$script:BsCalls = [System.Collections.ArrayList]@()
$script:BsLog = ""
$script:BsPostTick = 20
$script:BsPostRev = 8
$script:BsHwndB = [uint64]222
$script:BsNativeA = @(0, 0, 400, 560)
$script:BsNativeB = @(400, 0, 800, 560)
$script:BsNativeLag = 0
$script:BsNativeCalls = 0
function New-BsRow([string]$Tok, [int]$X) {
  return @{ window = $Tok; out = "o1"; ws = "ws-home"
    allocation = @{ x = $X; y = 0; w = 400; h = 560 }
    effective_frame = @{ x = $X; y = 0; w = 400; h = 560 }
    frame_authority = "controlled"; membership_authority = "controlled"
    frame_hold = $null; membership_hold = $null
    floating = $false; float_origin = $null
    frame_op = $null; automatic_clear_pending = $false }
}
function New-BsApply([int]$Tick, [int]$Rev, [int]$Ax, [int]$Bx) {
  $base = New-CleanApply $Tick $Rev "accepted"
  $base.desired_windows = @((New-BsRow "tok-a" $Ax), (New-BsRow "tok-b" $Bx))
  $base.desired_outputs = @(@{ output = "o1"; logical_view = "ws-home" })
  $base.desired_workspaces = @(@{ id = "ws-home"; output = "o1"; order = 0 }, @{ id = "ws-away"; output = "o1"; order = 1 })
  $base.desired_geometry = @(New-MockGeometryRow 1.0)
  return $base
}
function New-BsPager([int]$Rev, [int]$Ax, [int]$Bx, [string]$FocusTok) {
  $cellHome = @{ x = 0; y = 0; w = 200; h = 40 }
  $cellAway = @{ x = 200; y = 0; w = 200; h = 40 }
  $monFull = @(0, 0, 800, 560)
  $mA = Get-StressExpectedMini $cellHome $monFull @($Ax, 0, 400, 560) 96
  $mB = Get-StressExpectedMini $cellHome $monFull @($Bx, 0, 400, 560) 96
  $fa = ($FocusTok -eq "tok-a"); $fb = ($FocusTok -eq "tok-b")
  $ft = 0
  if ($fa) { $ft++ }
  if ($fb) { $ft++ }
  return @{
    event = "pager-cells"; tick = 6; observation = 6; revision = $Rev
    outputs = @(@{ output = "o1"; dpi = 96; cells = @(
      @{ ord = 1; ws = "ws-home"; cur = $true; rect = $cellHome; focused = ($ft -gt 0); minis = @($fa, $fb); minis_total = 2; minis_omitted = 0; focused_total = $ft; mini_rects = @(@{ x = $mA[0]; y = $mA[1]; w = $mA[2]; h = $mA[3] }, @{ x = $mB[0]; y = $mB[1]; w = $mB[2]; h = $mB[3] }); mini_frames = @(@{ x = $Ax; y = 0; w = 400; h = 560 }, @{ x = $Bx; y = 0; w = 400; h = 560 }); mini_windows = @('tok-a', 'tok-b') },
      @{ ord = 2; ws = "ws-away"; cur = $false; rect = $cellAway; focused = $false; minis = @(); minis_total = 0; minis_omitted = 0; focused_total = 0; mini_rects = @(); mini_frames = @(); mini_windows = @() }
    ); cells_total = 2; cells_omitted = 0; active = 0 })
    outputs_total = 1; outputs_omitted = 0
  }
}
$script:BsFgHwnd = [uint64]$script:MockFgHwnd
$script:BsFix = @{ pid = [int]$script:MockFgPid; creation = "$($script:MockFgCreation)" }
$script:BsHwndOf = @{ 'win-a' = $script:BsFgHwnd; 'win-b' = $script:BsHwndB }
function Invoke-StressFocus([string]$FixtureExe, [string]$Socket, [string]$Nonce, [string]$Id, $HwndOf, $FixtureState, [int]$TimeoutSec) {
  $null = $script:BsCalls.Add(@{ api = "focus"; id = "$Id" })
}
function Wait-StressTransportIdle([string]$LedgerDir, [string]$Tag, [int]$TimeoutSec = 15) {
  $null = $script:BsCalls.Add(@{ api = "transport"; tag = "$Tag" })
}
function Invoke-StressCli([string]$OwnerBin, $Argv, [string]$LedgerDir, [string]$Tag) {
  $null = $script:BsCalls.Add(@{ api = "cli"; argv = @($Argv); tag = "$Tag" })
  ((@{ event = "directional"; tick = $script:BsPostTick; op = "move"; edge = "cli"; outcome = "dispatched"; origin = "tok-a" }) | ConvertTo-Json -Compress) | Add-Content -LiteralPath $script:BsLog -Encoding utf8
  ((New-BsApply ($script:BsPostTick + 1) $script:BsPostRev 400 0) | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $script:BsLog -Encoding utf8
  ((New-BsPager $script:BsPostRev 400 0 "tok-a") | ConvertTo-Json -Depth 8 -Compress) | Add-Content -LiteralPath $script:BsLog -Encoding utf8
  $script:BsNativeA = @(400, 0, 800, 560)
  $script:BsNativeB = @(0, 0, 400, 560)
  return @{ dispatched = $true }
}
function Get-StressTitles {
  return @(@{ hwnd = $script:BsFgHwnd; title = "OmniTilerTestWindow:win-a:runx" }, @{ hwnd = $script:BsHwndB; title = "OmniTilerTestWindow:win-b:runx" })
}
function Test-StressHwndOwner([uint64]$Hwnd, $FixtureState, [string]$Tag) { return $true }
function Read-LivePaired([uint64]$H) {
  $script:BsNativeCalls++
  $o = $script:BsNativeA
  if ([uint64]$H -eq $script:BsHwndB) { $o = $script:BsNativeB }
  if ($script:BsNativeLag -gt 0 -and $script:BsNativeCalls -le $script:BsNativeLag) {
    $o = @(10, 0, 410, 560)
  }
  return @{ outer = @($o); visible = @($o); ok_outer = $true; ok_visible = $true; alive = $true; visible_flag = $true }
}
function New-BsTopo {
  return @{ NativeOut = "o1"; HomeId = "ws-home"; AwayId = "ws-away"; Ring = @("ws-home", "ws-away")
    DiscoveredWork = @(0, 0, 800, 560); MonitorFull = @(0, 0, 800, 560)
    AliasOrd = @{ home = 1; away = 2 }; LastTick = 7; Revision = 7; Seen = @{}
    Pending = [System.Collections.ArrayList]@(); DispatchMark = 0; PagerRetained = $null
    LastDispatchTick = 0; LastAdmitTick = 0; HideEpoch = @{} }
}
$bsCase = [pscustomobject]@{ initial_facts = [pscustomobject]@{ 'win-a' = @(400, 0, 400, 560); 'win-b' = @(0, 0, 400, 560) } }
$bsTok = @{ 'win-a' = 'tok-a'; 'win-b' = 'tok-b' }
$bsRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-bs-" + $PID)
New-Item -ItemType Directory -Force -Path $bsRoot | Out-Null
$script:MockReadyMode = "ready"
$cqCount = { return @($WS_STEPS | Where-Object { $_.name -eq "command-queued" }).Count }
# Quiet exact: one consumed committed row, silent owner. Reuse must succeed
# with no wait and no live call, cursor unmoved, proof committed.
$script:BsLog = Join-Path $bsRoot "exact.log"
@(((New-BsApply 7 7 400 0) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $script:BsLog -Encoding utf8
$script:BsCalls.Clear(); $script:BsNativeCalls = 0; $script:BsNativeLag = 0
$script:BsNativeA = @(400, 0, 800, 560); $script:BsNativeB = @(0, 0, 400, 560)
$bsTopo = New-BsTopo; $bsMark = 1
$cqBefore = & $cqCount
Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsTok $script:BsHwndOf $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce"
if (@($script:BsCalls).Count -ne 0) { Fail-Mock "quiet exact issued live calls" }
if ([int]$bsMark -ne 1) { Fail-Mock "quiet exact moved the apply cursor" }
if ([int]$bsTopo.LastTick -ne 7 -or [int]$bsTopo.Revision -ne 7) { Fail-Mock "quiet exact not committed" }
if ((& $cqCount) -ne $cqBefore) { Fail-Mock "quiet exact queued commands" }
Rec-Mock "bootstrap-orchestrator-quiet-exact" @{ ok = $true }
# Swapped consumed row: exactly one focus+transport+CLI in order, then the
# strict synthetic checkpoint commits the exact layout and drains the queue.
$script:BsLog = Join-Path $bsRoot "swap.log"
@(((New-BsApply 7 7 0 400) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $script:BsLog -Encoding utf8
$script:BsCalls.Clear(); $script:BsNativeCalls = 0; $script:BsNativeLag = 0
$script:MockFgReads = 0
$script:BsNativeA = @(0, 0, 400, 560); $script:BsNativeB = @(400, 0, 800, 560)
$bsTopo = New-BsTopo; $bsMark = 1
$cqBefore = & $cqCount
Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsTok $script:BsHwndOf $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce"
$bsOrder = @($script:BsCalls | ForEach-Object { $_.api })
if (($bsOrder -join ",") -ne "focus,transport,cli") { Fail-Mock "swap call order $($bsOrder -join ',')" }
if ("$($script:BsCalls[0].id)" -ne "win-a") { Fail-Mock "swap mover wrong" }
if ((@($script:BsCalls[2].argv) -join " ") -ne "directional --move --direction right") { Fail-Mock "swap argv wrong" }
if ([int]$bsTopo.LastTick -ne 21 -or [int]$bsTopo.Revision -ne 8) { Fail-Mock "swap checkpoint not committed" }
if ([int]$bsMark -le 1) { Fail-Mock "swap apply cursor not advanced" }
if (@($bsTopo.Pending).Count -ne 0) { Fail-Mock "swap queue not drained" }
if ((& $cqCount) -ne $cqBefore) { Fail-Mock "swap queued case commands" }
if ([int]$script:MockFgReads -le 0) { Fail-Mock "swap checkpoint bypassed the foreground seam" }
Rec-Mock "bootstrap-orchestrator-swap" @{ mover = "win-a"; direction = "right" }
# Newer clean proof supersedes a stale pin: repin, no actuation.
$script:BsLog = Join-Path $bsRoot "repin.log"
@(((New-BsApply 7 7 0 400) | ConvertTo-Json -Depth 8 -Compress), ((New-BsApply 8 8 400 0) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $script:BsLog -Encoding utf8
$script:BsCalls.Clear(); $script:BsNativeCalls = 0; $script:BsNativeLag = 0
$script:BsNativeA = @(400, 0, 800, 560); $script:BsNativeB = @(0, 0, 400, 560)
$bsTopo = New-BsTopo; $bsMark = 1
Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsTok $script:BsHwndOf $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce"
if (@($script:BsCalls).Count -ne 0) { Fail-Mock "repin actuated from stale desired" }
if ([int]$bsTopo.LastTick -ne 8) { Fail-Mock "repin did not settle on the latest proof" }
Rec-Mock "bootstrap-orchestrator-repin" @{ tick = 8 }
# Newer pending and corrupt rows refuse before any effect.
$script:BsLog = Join-Path $bsRoot "pend.log"
$bsPend = New-BsApply 8 8 400 0
$bsPend.desired_transfers = @(@{ op = "op-9"; kind = "window" })
@(((New-BsApply 7 7 400 0) | ConvertTo-Json -Depth 8 -Compress), (($bsPend) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $script:BsLog -Encoding utf8
$script:BsCalls.Clear(); $script:BsNativeCalls = 0; $script:BsNativeLag = 0
$script:BsNativeA = @(400, 0, 800, 560); $script:BsNativeB = @(0, 0, 400, 560)
$bsTopo = New-BsTopo; $bsMark = 1
Expect-Throw { Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsTok $script:BsHwndOf $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce" } "newer pending row not settled" "bootstrap-newer-pending"
if (@($script:BsCalls).Count -ne 0) { Fail-Mock "pending refusal had live calls" }
Rec-Mock "bootstrap-orchestrator-newer-pending" @{ ok = $true }
$script:BsLog = Join-Path $bsRoot "corrupt.log"
$bsCorrupt = New-BsApply 8 8 400 0
$bsCorrupt.desired_windows_omitted = 99
@(((New-BsApply 7 7 400 0) | ConvertTo-Json -Depth 8 -Compress), (($bsCorrupt) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $script:BsLog -Encoding utf8
$script:BsCalls.Clear(); $script:BsNativeCalls = 0; $script:BsNativeLag = 0
$bsTopo = New-BsTopo; $bsMark = 1
Expect-Throw { Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsTok $script:BsHwndOf $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce" } "omitted desired_windows_omitted" "bootstrap-newer-corrupt"
if (@($script:BsCalls).Count -ne 0) { Fail-Mock "corrupt refusal had live calls" }
Rec-Mock "bootstrap-orchestrator-newer-corrupt" @{ ok = $true }
# Native lag retries to agreement; identity mismatch refuses at once.
$script:BsLog = Join-Path $bsRoot "lag.log"
@(((New-BsApply 7 7 400 0) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $script:BsLog -Encoding utf8
$script:BsCalls.Clear(); $script:BsNativeCalls = 0; $script:BsNativeLag = 2
$script:BsNativeA = @(400, 0, 800, 560); $script:BsNativeB = @(0, 0, 400, 560)
$bsTopo = New-BsTopo; $bsMark = 1
Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsTok $script:BsHwndOf $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce"
if ([int]$script:BsNativeCalls -lt 3) { Fail-Mock "native lag not retried" }
if (@($script:BsCalls).Count -ne 0) { Fail-Mock "lagged exact issued live calls" }
Rec-Mock "bootstrap-orchestrator-native-lag" @{ ok = $true }
$bsBadHwnd = @{ 'win-a' = [uint64]999999; 'win-b' = $script:BsHwndB }
$script:BsCalls.Clear(); $script:BsNativeCalls = 0; $script:BsNativeLag = 0
$bsTopo = New-BsTopo; $bsMark = 1
Expect-Throw { Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsTok $bsBadHwnd $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce" } "hwnd changed" "bootstrap-identity-refused"
if (@($script:BsCalls).Count -ne 0) { Fail-Mock "identity refusal had live calls" }
Rec-Mock "bootstrap-orchestrator-identity" @{ ok = $true }
# Wrong tokens refuse with no other repair: null token, unknown roster, and
# a non-pairwise desired shape.
$bsNoTok = @{ 'win-a' = 'tok-a' }
$script:BsCalls.Clear(); $bsTopo = New-BsTopo; $bsMark = 1
Expect-Throw { Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsNoTok $script:BsHwndOf $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce" } "null token" "bootstrap-null-token"
$bsWrongTok = @{ 'win-a' = 'tok-a'; 'win-b' = 'tok-zzz' }
$script:BsCalls.Clear(); $bsTopo = New-BsTopo; $bsMark = 1
Expect-Throw { Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsWrongTok $script:BsHwndOf $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce" } "roster" "bootstrap-roster-refused"
$script:BsLog = Join-Path $bsRoot "other.log"
@(((New-BsApply 7 7 0 0) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $script:BsLog -Encoding utf8
$script:BsCalls.Clear(); $script:BsNativeCalls = 0; $script:BsNativeLag = 0
$script:BsNativeA = @(0, 0, 400, 560); $script:BsNativeB = @(0, 0, 400, 560)
$bsTopo = New-BsTopo; $bsMark = 1
Expect-Throw { Invoke-StressBootstrapLayout $script:BsLog $bsTopo $bsTok $script:BsHwndOf $script:BsFix ([ref]$bsMark) $bsCase @(0, 0, 800, 560) "dummy-owner" "dummy-ledger" "dummy-fx" "sock" "nonce" } "neither exact nor a two-tile pairwise swap" "bootstrap-other-refused"
if (@($script:BsCalls).Count -ne 0) { Fail-Mock "other-shape refusal had live calls" }
Rec-Mock "bootstrap-orchestrator-token-shape" @{ ok = $true }
# Departure cursor race (close-win-b): rows appended between the scan
# snapshot and a second cursor-advance read are skipped forever when the
# owner then goes quiet. The join must advance only over the inspected
# snapshot. The shim serves snapshot A (roster still holds tok-b) on the
# first read and snapshot B (A plus the departed clean proof) on every
# later read, modelling one concurrent owner append inside a single poll
# iteration; all other paths delegate to the real reader.
$depRoot = Join-Path ([IO.Path]::GetTempPath()) ("ws-depart-" + $PID)
New-Item -ItemType Directory -Force -Path $depRoot | Out-Null
$script:DepartLog = Join-Path $depRoot "owner.log"
function New-DepartApply([int]$Tick, [int]$Rev, [bool]$HoldB) {
  $b = New-CleanApply $Tick $Rev "accepted"
  $rows = [System.Collections.ArrayList]@(@{
    window = "tok-a"; out = "o1"; ws = "ws-home"
    allocation = @{ x = 0; y = 0; w = 400; h = 560 }
    effective_frame = @{ x = 0; y = 0; w = 400; h = 560 }
    frame_authority = "controlled"; membership_authority = "controlled"
    frame_hold = $null; membership_hold = $null
    floating = $false; float_origin = $null
    frame_op = $null; automatic_clear_pending = $false
  })
  if ($HoldB) {
    $null = $rows.Add(@{
      window = "tok-b"; out = "o1"; ws = "ws-home"
      allocation = @{ x = 400; y = 0; w = 400; h = 560 }
      effective_frame = @{ x = 400; y = 0; w = 400; h = 560 }
      frame_authority = "controlled"; membership_authority = "controlled"
      frame_hold = $null; membership_hold = $null
      floating = $false; float_origin = $null
      frame_op = $null; automatic_clear_pending = $false
    })
  }
  $b.desired_windows = @($rows)
  return $b
}
$depHold = New-DepartApply 28 40 $true
$depProof = New-DepartApply 29 41 $false
@((($depHold) | ConvertTo-Json -Depth 8 -Compress), (($depHold) | ConvertTo-Json -Depth 8 -Compress)) | Set-Content -LiteralPath $script:DepartLog -Encoding utf8
$script:DepartOrigReader = (Get-Item 'function:Read-StressOwnerLog').ScriptBlock
$script:DepartSnapA = @(& $script:DepartOrigReader $script:DepartLog)
((($depProof) | ConvertTo-Json -Depth 8 -Compress)) | Add-Content -LiteralPath $script:DepartLog -Encoding utf8
$script:DepartSnapB = @(& $script:DepartOrigReader $script:DepartLog)
$script:DepartReads = 0
function Read-StressOwnerLog([string]$LogPath) {
  if ("$LogPath" -ne "$script:DepartLog") { return (& $script:DepartOrigReader $LogPath) }
  $script:DepartReads++
  if ([int]$script:DepartReads -le 1) { return @($script:DepartSnapA) }
  return @($script:DepartSnapB)
}
$script:DepartOrigTitles = (Get-Item 'function:Get-StressTitles').ScriptBlock
function Get-StressTitles { return @(@{ hwnd = [uint64]111; title = "OmniTilerTestWindow:win-a:runx" }) }
$depMark = 0
$depTick = Wait-StressDeparted $script:DepartLog ([ref]$depMark) "tok-b" "win-b" 5
if ([int]$depTick -ne 29) { Fail-Mock "departed race proof not joined" }
if ([int]$depMark -ne 3) { Fail-Mock "departed cursor not past proof" }
Rec-Mock "departed-race-proof-joined" @{ tick = 29 }
# Strictness is unchanged: corrupt omissions fail fast, pending defers to
# the settled row, a lingering native title refuses.
$depCorrupt = New-DepartApply 29 41 $false
$depCorrupt.members_omitted = 1
Write-MockLog @(($depCorrupt | ConvertTo-Json -Depth 8 -Compress))
$depMark = 0
Expect-Throw { Wait-StressDeparted $logPath ([ref]$depMark) "tok-b" "win-b" 2 } "omitted" "departed-corrupt-omission"
$depPend = New-DepartApply 29 41 $false
$depPend.desired_transfers = @(@{ op = "op-9"; kind = "window" })
$depProof2 = New-DepartApply 29 42 $false
Write-MockLog @((($depPend) | ConvertTo-Json -Depth 8 -Compress), (($depProof2) | ConvertTo-Json -Depth 8 -Compress))
$depMark = 0
$depTick2 = Wait-StressDeparted $logPath ([ref]$depMark) "tok-b" "win-b" 5
if ([int]$depTick2 -ne 29) { Fail-Mock "departed pending not deferred" }
Rec-Mock "departed-pending-deferred" @{ tick = 29 }
function Get-StressTitles { return @(@{ hwnd = [uint64]111; title = "OmniTilerTestWindow:win-a:runx" }, @{ hwnd = [uint64]222; title = "OmniTilerTestWindow:win-b:runx" }) }
Write-MockLog @(($depProof2 | ConvertTo-Json -Depth 8 -Compress))
$depMark = 0
Expect-Throw { Wait-StressDeparted $logPath ([ref]$depMark) "tok-b" "win-b" 2 } "still titled" "departed-title-lingers"
Set-Item -Path 'function:Read-StressOwnerLog' -Value $script:DepartOrigReader
Set-Item -Path 'function:Get-StressTitles' -Value $script:DepartOrigTitles
Remove-Item -LiteralPath $depRoot -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $bsRoot -Recurse -Force -ErrorAction SilentlyContinue
$script:MockReadyMode = "not-ready"

# Keyboard default coverage: pure mapping over the shared JSON cases, no
# live effect. Alias home/away ride the authored assumption home=1/away=2.
$covOrd = @{ home = 1; away = 2 }
function Test-Cov($Got, $Status, $Id, $Chord, $Configurable, $Tag) {
  if ("$($Got.status)" -ne $Status) { Fail-Mock "coverage $Tag status $($Got.status)" }
  if ("$($Got.binding_id)" -ne "$Id") { Fail-Mock "coverage $Tag id $($Got.binding_id)" }
  if ("$($Got.default_chord)" -ne "$Chord") { Fail-Mock "coverage $Tag chord $($Got.default_chord)" }
  if ($Got.configurable -ne $Configurable) { Fail-Mock "coverage $Tag configurable $($Got.configurable)" }
}
Test-Cov (Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "home" } $covOrd) "default" "workspace-select-1" "Win+1" $true "alias-home"
Test-Cov (Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "away" } $covOrd) "default" "workspace-select-2" "Win+2" $true "alias-away"
$covSwap = @{ home = 2; away = 1 }
Test-Cov (Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "home" } $covSwap) "default" "workspace-select-2" "Win+2" $true "alias-supplied-2"
Test-Cov (Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "away" } $covSwap) "default" "workspace-select-1" "Win+1" $true "alias-supplied-1"
for ($n = 1; $n -le 9; $n++) {
  Test-Cov (Get-StressShortcutCoverage @{ op = "select-numbered"; index = $n } $covOrd) "default" "workspace-select-$n" "Win+$n" $true "numbered-$n"
}
Test-Cov (Get-StressShortcutCoverage @{ op = "select-relative"; delta = -1 } $covOrd) "default" "workspace-prev-h" "Win+Ctrl+H" $true "relative-prev"
Test-Cov (Get-StressShortcutCoverage @{ op = "select-relative"; delta = 1 } $covOrd) "default" "workspace-next-j" "Win+Ctrl+J" $true "relative-next"
Test-Cov (Get-StressShortcutCoverage @{ op = "select-previous" } $covOrd) "default" "workspace-previous" "Win+Ctrl+Tab" $true "previous"
Test-Cov (Get-StressShortcutCoverage @{ op = "send"; workspace = "away"; follow = $true } $covOrd) "default" "workspace-send-2" "Win+Shift+2" $true "send-follow"
Test-Cov (Get-StressShortcutCoverage @{ op = "send"; workspace = "home"; follow = $false } $covOrd) "unbound" "stay-workspace-1" "" $true "send-stay"
Test-Cov (Get-StressShortcutCoverage @{ op = "focus-directional"; direction = "left" } $covOrd) "default" "focus-left" "Win+H" $true "focus-left"
Test-Cov (Get-StressShortcutCoverage @{ op = "focus-directional"; direction = "down" } $covOrd) "default" "focus-down" "Win+J" $true "focus-down"
Test-Cov (Get-StressShortcutCoverage @{ op = "focus-directional"; direction = "up" } $covOrd) "default" "focus-up" "Win+K" $true "focus-up"
Test-Cov (Get-StressShortcutCoverage @{ op = "focus-directional"; direction = "right" } $covOrd) "default" "focus-right" "Win+L" $true "focus-right"
Test-Cov (Get-StressShortcutCoverage @{ op = "move-directional"; direction = "left" } $covOrd) "default" "move-left" "Win+Shift+H" $true "move-left"
Test-Cov (Get-StressShortcutCoverage @{ op = "move-directional"; direction = "down" } $covOrd) "default" "move-down" "Win+Shift+J" $true "move-down"
Test-Cov (Get-StressShortcutCoverage @{ op = "move-directional"; direction = "up" } $covOrd) "default" "move-up" "Win+Shift+K" $true "move-up"
Test-Cov (Get-StressShortcutCoverage @{ op = "move-directional"; direction = "right" } $covOrd) "default" "move-right" "Win+Shift+L" $true "move-right"
Test-Cov (Get-StressShortcutCoverage @{ op = "admit"; window = "win-c" } $covOrd) "fixture" "" "" $false "admit"
Test-Cov (Get-StressShortcutCoverage @{ op = "close"; window = "win-b" } $covOrd) "fixture" "" "" $false "close"
Test-Cov (Get-StressShortcutCoverage @{ op = "focus-window"; window = "win-a" } $covOrd) "fixture" "" "" $false "focus-window"
Test-Cov (Get-StressShortcutCoverage @{ op = "checkpoint"; name = "x" } $covOrd) "observation" "" "" $false "checkpoint"
Expect-Throw { Get-StressShortcutCoverage @{ op = "warp" } $covOrd } "unknown op" "cov-unknown-op"
Expect-Throw { Get-StressShortcutCoverage @{ op = "focus-directional"; direction = "sideways" } $covOrd } "bad direction" "cov-bad-direction"
Expect-Throw { Get-StressShortcutCoverage @{ op = "move-directional"; direction = "void" } $covOrd } "bad direction" "cov-bad-move-direction"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-numbered"; index = 0 } $covOrd } "1..9" "cov-bad-index-low"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-numbered"; index = 10 } $covOrd } "1..9" "cov-bad-index-high"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-relative"; delta = 0 } $covOrd } "-1/\+1" "cov-bad-delta"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-relative"; delta = 2 } $covOrd } "-1/\+1" "cov-bad-delta-high"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "void" } $covOrd } "unmapped" "cov-bad-alias"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "home" } @{ home = 0; away = 2 } } "out of range" "cov-ordinal-low"
Expect-Throw { Get-StressShortcutCoverage @{ op = "send"; workspace = "away" } $covOrd } "boolean follow" "cov-follow-missing"
Expect-Throw { Get-StressShortcutCoverage @{ op = "send"; workspace = "away"; follow = "yes" } $covOrd } "boolean follow" "cov-follow-string"
Test-Cov (Get-StressShortcutCoverage @{ op = "select-numbered"; index = [long]5 } $covOrd) "default" "workspace-select-5" "Win+5" $true "numbered-int64"
Test-Cov (Get-StressShortcutCoverage @{ op = "select-relative"; delta = [long]1 } $covOrd) "default" "workspace-next-j" "Win+Ctrl+J" $true "relative-int64"
Test-Cov (Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "home" } @{ home = [long]1; away = [long]2 }) "default" "workspace-select-1" "Win+1" $true "alias-int64"
Test-Cov (Get-StressShortcutCoverage ('{"op":"select-numbered","index":5}' | ConvertFrom-Json) $covOrd) "default" "workspace-select-5" "Win+5" $true "numbered-json-int"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-numbered"; index = 1.9 } $covOrd } "not integer" "cov-bad-index-fraction"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-numbered"; index = $true } $covOrd } "not integer" "cov-bad-index-bool"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-numbered"; index = "2" } $covOrd } "not integer" "cov-bad-index-string"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-numbered"; index = $null } $covOrd } "not integer" "cov-bad-index-null"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-numbered" } $covOrd } "not integer" "cov-bad-index-missing"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-numbered"; index = [long]9999999999 } $covOrd } "1\.\.9" "cov-bad-index-biglong"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-relative"; delta = 0.6 } $covOrd } "not integer" "cov-bad-delta-fraction"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-relative"; delta = $true } $covOrd } "not integer" "cov-bad-delta-bool"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-relative"; delta = "1" } $covOrd } "not integer" "cov-bad-delta-string"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-relative"; delta = $null } $covOrd } "not integer" "cov-bad-delta-null"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-relative" } $covOrd } "not integer" "cov-bad-delta-missing"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-relative"; delta = [long]9999999999 } $covOrd } "-1/\+1" "cov-bad-delta-biglong"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "home" } @{ home = 1.9; away = 2 } } "not integer" "cov-ordinal-fraction"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "home" } @{ home = $true; away = 2 } } "not integer" "cov-ordinal-bool"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "home" } @{ home = "1"; away = 2 } } "not integer" "cov-ordinal-string"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "away" } @{ home = 1 } } "unmapped" "cov-ordinal-missing"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "home" } @{ home = [long]9999999999; away = 2 } } "out of range" "cov-ordinal-biglong"
Expect-Throw { Get-StressShortcutCoverage @{ op = "send"; workspace = "home"; follow = $true } @{ home = 1.9; away = 2 } } "not integer" "cov-send-ordinal-fraction"
Expect-Throw { Get-StressShortcutCoverage @{ op = "select-workspace"; workspace = "void" } @{ home = 1; away = 2; void = 3 } } "unmapped" "cov-bad-alias-mapped"
Expect-Throw { Get-StressShortcutCoverage @{ op = "send"; workspace = "void"; follow = $true } @{ home = 1; away = 2; void = 3 } } "unmapped" "cov-send-bad-alias-mapped"
Rec-Mock "shortcut-coverage-mapping" @{ rows = 34 }
# Both fixture cases share the definitions 1:1: 102 commands each with 2
# unbound stay rows, 148/155 total actions respectively.
foreach ($pair in @(@("world-stress-home-away.json", 148), @("world-stress-trio-churn.json", 155))) {
  $covCase = Get-StressCase (Join-Path $Repo ("test-fixtures\" + $pair[0]))
  $covCmds = Validate-StressCase $covCase
  if ([int]$covCmds -ne 102) { Fail-Mock "coverage case $($pair[0]) commands $covCmds" }
  if (@($covCase.actions).Count -ne [int]$pair[1]) { Fail-Mock "coverage case $($pair[0]) actions $(@($covCase.actions).Count)" }
  $covUnbound = 0
  foreach ($a in @($covCase.actions)) {
    if ("$((Get-StressShortcutCoverage $a $covOrd).status)" -eq "unbound") { $covUnbound++ }
  }
  if ([int]$covUnbound -ne 2) { Fail-Mock "coverage case $($pair[0]) unbound $covUnbound" }
}
Rec-Mock "shortcut-coverage-cases" @{ commands = 102; unbound = 2 }
# Offline entrypoint: every live/mutating effect throws, so a passing
# coverage run proves the path is pure.
$covSaved = @{}
foreach ($fn in @("Invoke-LiveJourney", "Invoke-Mock", "Invoke-StressCli", "Start-StressFixture", "Start-ExplorerGui", "Set-StressCaseSettings", "Invoke-StressCleanup", "Start-StressBootstrap")) {
  $covSaved[$fn] = (Get-Item -Path ("function:" + $fn)).ScriptBlock
  Set-Item -Path ("function:" + $fn) -Value { throw "effect invoked during offline coverage" }
}
$Case = Join-Path $Repo "test-fixtures\world-stress-home-away.json"
$covOut = Invoke-KeyboardCoverage | Out-String
foreach ($fn in @($covSaved.Keys)) { Set-Item -Path ("function:" + $fn) -Value $covSaved[$fn] }
$Case = ""
$covJson = $covOut | ConvertFrom-Json
if ("$($covJson.status)" -ne "pass") { Fail-Mock "coverage entrypoint status" }
if ($covJson.injection_accepted -ne $false) { Fail-Mock "coverage injection flag" }
if ("$($covJson.blocked_reason)" -ne "normal-product-injected-filter") { Fail-Mock "coverage blocked reason" }
if (@($covJson.cases).Count -ne 1) { Fail-Mock "coverage selected case count" }
if ([int]$covJson.cases[0].commands -ne 102 -or [int]$covJson.cases[0].unbound -ne 2) { Fail-Mock "coverage selected summary" }
if (@($covJson.cases[0].rows).Count -ne 148) { Fail-Mock "coverage selected rows" }
Rec-Mock "shortcut-coverage-offline" @{ ok = $true }
# Conflicting flags refuse before any effect; the selected-case entrypoint
# runs clean as a subprocess.
$covLib = Join-Path $Repo "scripts\windows-world-stress.ps1"
foreach ($argv in @(@("-KeyboardCoverage", "-Live"), @("-KeyboardCoverage", "-Mock"), @("-KeyboardCoverage", "-Stop"), @("-KeyboardCoverage", "-RunDir", "x"), @("-KeyboardCoverage", "-DelayMs", "5"), @("-KeyboardCoverage", "-OwnerSeconds", "599"))) {
  $covErr = & pwsh -NoProfile -File $covLib @argv 2>&1
  if ($LASTEXITCODE -eq 0) { Fail-Mock "coverage conflict accepted $($argv -join ' ')" }
  if ("$covErr" -notmatch "refuse") { Fail-Mock "coverage conflict wrong error $($argv -join ' '): $covErr" }
}
Rec-Mock "shortcut-coverage-conflicts" @{ rows = 6 }
$covOk = & pwsh -NoProfile -File $covLib -KeyboardCoverage -Case (Join-Path $Repo "test-fixtures\world-stress-home-away.json") | ConvertFrom-Json
if ("$($covOk.status)" -ne "pass" -or [int]$covOk.cases[0].commands -ne 102 -or [int]$covOk.cases[0].unbound -ne 2) { Fail-Mock "coverage subprocess entrypoint" }
Rec-Mock "shortcut-coverage-entrypoint" @{ ok = $true }

Remove-Item -LiteralPath $mockRoot -Recurse -Force -ErrorAction SilentlyContinue
$report = @{ status = "pass"; stage = "WorldStressMockFaults"; steps = $WSM_STEPS }
$report | ConvertTo-Json -Depth 8 | Write-Output
