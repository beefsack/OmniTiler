$ErrorActionPreference = "Stop"
# Offline fault-injection mock for scripts/windows-live-lib.ps1.
# No owner launch, no window calls, no processes, no hooks: every live-API
# function is shadowed below and file operations stay inside a fresh temp
# dir. Drivers prove the desktop; this proves the harness logic.
#   pwsh -NoProfile -File scripts/windows-live-lib.mock.ps1
$Repo = Split-Path -Parent $PSScriptRoot
. (Join-Path $Repo "scripts\windows-live-lib.ps1")

$MockRoot = Join-Path ([IO.Path]::GetTempPath()) ("live-lib-mock-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $MockRoot | Out-Null
$script:MockPass = 0
$script:MockFail = 0
function Mock-Ok([string]$Name) { $script:MockPass++; Write-Output "mock pass: $Name" }
function Mock-Bad([string]$Name, [string]$Detail) {
  $script:MockFail++
  Write-Output "mock FAIL: $Name :: $Detail"
}
function Mock-Throws([string]$Name, [scriptblock]$Sb, [string]$Want) {
  try { & $Sb | Out-Null; Mock-Bad $Name "expected throw, none occurred" }
  catch {
    if ("$($_.Exception.Message)" -match $Want) { Mock-Ok $Name }
    else { Mock-Bad $Name "wrong throw: $($_.Exception.Message)" }
  }
}

# ---- live-API shadows (no user32, no processes, no external tools) ----
$script:MockProcs = @{}
$script:MockGoneIds = @()
$script:MockProcObjs = @{}
function Get-Process {
  [CmdletBinding()]
  param([int]$Id)
  if ($script:MockGoneIds -contains $Id -or -not $script:MockProcs.ContainsKey($Id)) {
    $er = New-Object Management.Automation.ErrorRecord(
      (New-Object Exception("No process with ID $Id")),
      "NoProcessFoundForGivenId", "ObjectNotFound", $Id)
    $PSCmdlet.ThrowTerminatingError($er)
  }
  if (-not $script:MockProcObjs.ContainsKey($Id)) {
    $e = $script:MockProcs[$Id]
    $obj = New-Object PSObject -Property @{ Path = $e.Path; StartTime = $e.StartTime }
    $obj | Add-Member -MemberType ScriptProperty -Name HasExited -Value {
      $script:MockGoneIds -contains $this.MockPid
    }
    $obj | Add-Member -NotePropertyName MockPid -NotePropertyValue $Id
    $script:MockProcObjs[$Id] = $obj
  }
  return $script:MockProcObjs[$Id]
}
$script:MockWaitCalls = 0
$script:MockWaitSeen = @()
$script:MockWaitTimeouts = @()
$script:MockWaitMode = ""
function Wait-Process {
  [CmdletBinding()]
  param([int]$Timeout = 0, [switch]$PassThru, [Parameter(ValueFromPipeline = $true)]$InputObject)
  process {
    if ($null -eq $InputObject) { return }
    $objs = @($InputObject)
    $script:MockWaitCalls++
    $script:MockWaitTimeouts += @($Timeout)
    $script:MockWaitSeen = @($script:MockWaitSeen) + @(0..($objs.Count - 1) | ForEach-Object { $objs[$_] })
    if ($script:MockWaitMode -eq "throw-unknown") {
      $er = New-Object Management.Automation.ErrorRecord(
        (New-Object InvalidOperationException("mock wait exploded")),
        "MockWaitFailed", "InvalidOperation", $null)
      $PSCmdlet.ThrowTerminatingError($er)
    }
    $stillLive = @($objs | Where-Object { -not $_.HasExited })
    if ($stillLive.Count -gt 0) {
      $o = $stillLive[0]
      $er = New-Object Management.Automation.ErrorRecord(
        (New-Object TimeoutException(
          "This command stopped operation because process `"$($o.MockPid)`" is not stopped in the specified time-out.")),
        "ProcessNotTerminated", "CloseError", $o)
      $PSCmdlet.ThrowTerminatingError($er)
    }
    if ($PassThru) { return $objs }
  }
}
$script:MockStepsThrowFor = @()
$script:MockStepsInner = $null
$script:MockNative = @{}
$script:MockCalls = @()
$script:MockCloseCalls = 0
function Invoke-LiveNative([string]$Exe, [string[]]$CliArgs) {
  $key = "$($CliArgs[0])"
  if ($key -eq "close") {
    $script:MockCloseCalls++
    $key = "close:$($CliArgs[1])"
  }
  $script:MockCalls += @("native:$key")
  if (-not $script:MockNative.ContainsKey($key)) { throw "mock: no native response for $key" }
  $r = $script:MockNative[$key]
  if ($r -is [hashtable]) {
    if ($r.ContainsKey("Then")) { & $r.Then }
    if ($r.ContainsKey("Throw")) { throw $r.Throw }
    return $r.Out
  }
  return $r
}
$script:MockSnaps = @{}
$script:MockInspectAbsent = @()
function Get-LiveHelperInspect {
  [CmdletBinding()]
  param([string]$HelperExe, [uint64]$Hwnd)
  if ($script:MockInspectAbsent -contains "$Hwnd") {
    $er = New-Object Management.Automation.ErrorRecord(
      (New-Object Exception("No process associated with hwnd $Hwnd")),
      "NoProcessFoundForHwnd", "ObjectNotFound", $Hwnd)
    $PSCmdlet.ThrowTerminatingError($er)
  }
  if (-not $script:MockSnaps.ContainsKey("$Hwnd")) { throw "mock: no snap for $Hwnd" }
  return $script:MockSnaps["$Hwnd"]
}
$script:MockSpi = @{ arranging = 1; pen = 35; abm = "1" }
$script:MockDriftPath = ""
function Get-LiveTaskbarSpi {
  if ($script:MockDriftPath -ne "") {
    Add-Content -LiteralPath $script:MockDriftPath -Value " " -Encoding utf8NoBOM
  }
  return $script:MockSpi
}
$script:MockPaired = @{ ok_outer = $false; ok_visible = $false }
function Read-LivePaired([uint64]$Hwnd) { return $script:MockPaired }
$script:MockCim = @()
function Get-CimInstance { param([string]$ClassName, [string]$Filter) return $script:MockCim }
$script:MockMiseOut = "stopped clean"
$script:MockMiseExit = 0
function mise { $global:LASTEXITCODE = $script:MockMiseExit; return $script:MockMiseOut }
function git { return "mockrev" }

# ---- shared fixtures ----
$MockExe = Join-Path $MockRoot "helper.exe"
$MockDt = (Get-Date).AddDays(-1)
$MockCreation = ("{0:x16}" -f $MockDt.ToUniversalTime().ToFileTimeUtc())
function Mock-Snap([uint64]$Hwnd, [int]$PidNum, [string]$Creation,
    [string]$Tag, [string]$Exe, [bool]$Visible) {
  return (@{ hwnd = $Hwnd; tag = $Tag; visible = $Visible;
    process = @{ pid = $PidNum; process_creation = $Creation;
      exe_path = $Exe; user_sid = "S-MOCK"; session_id = 1 } } |
    ConvertTo-Json -Depth 6 | ConvertFrom-Json)
}

# ---- 1. identity accept + refusals ----
$snap = Mock-Snap 111 4242 $MockCreation "tagA" $MockExe $false
try {
  Assert-LiveHelperIdentity $snap 111 4242 $MockCreation "tagA" $MockExe "id-accept"
  Mock-Ok "identity-accept"
} catch { Mock-Bad "identity-accept" "$($_.Exception.Message)" }
Mock-Throws "identity-refuses-tag" {
  Assert-LiveHelperIdentity $snap 111 4242 $MockCreation "other" $MockExe "id-tag"
} "tag mismatch"
Mock-Throws "identity-refuses-pid" {
  Assert-LiveHelperIdentity $snap 111 9999 $MockCreation "tagA" $MockExe "id-pid"
} "pid changed"
Mock-Throws "identity-refuses-creation" {
  Assert-LiveHelperIdentity $snap 111 4242 "deadbeefdeadbeef" "tagA" $MockExe "id-creation"
} "creation changed"
Mock-Throws "identity-refuses-exe" {
  Assert-LiveHelperIdentity $snap 111 4242 $MockCreation "tagA" "other.exe" "id-exe"
} "exe mismatch"

# ---- 2. OS creation crosscheck ----
$script:MockProcs[4242] = @{ Path = $MockExe; StartTime = $MockDt }
try {
  $null = Assert-LiveOsCreation 4242 $MockCreation $MockExe "os-accept"
  Mock-Ok "os-creation-accept"
} catch { Mock-Bad "os-creation-accept" "$($_.Exception.Message)" }
$script:MockProcs[4243] = @{ Path = "foreign.exe"; StartTime = $MockDt }
Mock-Throws "os-creation-refuses-exe" {
  Assert-LiveOsCreation 4243 $MockCreation $MockExe "os-exe"
} "OS exe mismatch"
Mock-Throws "os-creation-refuses-stale" {
  Assert-LiveOsCreation 4242 "deadbeefdeadbeef" $MockExe "os-stale"
} "OS creation changed"

# ---- 3. exact close paths (one-helper batches through the batch API) ----
$script:MockSnaps["111"] = $snap
$script:MockNative["close:111"] = @{ Out = '{"closed": true}';
  Then = { $script:MockGoneIds += @(4242) } }
$oneBatch = @(@{ index = 1; hwnd = [uint64]111; pid = 4242; creation = $MockCreation; tag = "tagA" })
try {
  $r = Close-LiveHelpersExact $MockExe $oneBatch ""
  if (@($r).Count -eq 1 -and @($r)[0].result -eq "exited") { Mock-Ok "close-exited" }
  else { Mock-Bad "close-exited" "got $(@($r)[0].result)" }
} catch { Mock-Bad "close-exited" "$($_.Exception.Message)" }
$script:MockGoneIds = @()
$script:MockNative["close:111"] = '{"closed": true}'
try {
  $r = Close-LiveHelpersExact $MockExe $oneBatch ""
  if (@($r)[0].result -eq "still-alive-after-5s") { Mock-Ok "close-still-alive" }
  else { Mock-Bad "close-still-alive" "got $(@($r)[0].result)" }
} catch { Mock-Bad "close-still-alive" "$($_.Exception.Message)" }
$script:MockGoneIds = @(4242)
try {
  $r = Close-LiveHelpersExact $MockExe $oneBatch ""
  if (@($r)[0].result -eq "absent-unexpected") { Mock-Ok "close-absent-anomaly" }
  else { Mock-Bad "close-absent-anomaly" "got $(@($r)[0].result)" }
} catch { Mock-Bad "close-absent-anomaly" "$($_.Exception.Message)" }
$script:MockGoneIds = @()
try {
  $r = Close-LiveHelpersExact $MockExe @(@{ index = 1; hwnd = [uint64]111; pid = 4243; creation = $MockCreation; tag = "tagA" }) ""
  if ($null -ne @($r)[0].error -and @($r)[0].error -match "not the helper") { Mock-Ok "batch-refuses-foreign-pid-recorded" }
  else { Mock-Bad "batch-refuses-foreign-pid-recorded" "got $(@($r)[0].error)" }
} catch { Mock-Bad "batch-refuses-foreign-pid-recorded" "$($_.Exception.Message)" }

# ---- 3b. batched close: mixed outcomes behind one shared Wait-Process ----
# 111 exits after close, 222 and 444 stay alive past the shared 5s window,
# 333 is absent at the OS lookup (never closed, never waited on). One
# Wait-Process invocation must see the exact captured Process objects.
$script:MockSnaps["222"] = (Mock-Snap 222 4244 $MockCreation "tagB" $MockExe $false)
$script:MockSnaps["333"] = (Mock-Snap 333 4245 $MockCreation "tagC" $MockExe $false)
$script:MockSnaps["444"] = (Mock-Snap 444 4246 $MockCreation "tagD" $MockExe $false)
$script:MockProcs[4244] = @{ Path = $MockExe; StartTime = $MockDt }
$script:MockProcs[4246] = @{ Path = $MockExe; StartTime = $MockDt }
# Prior cases left 4242 gone; the batch needs it alive at pre-verify and
# exiting only after its close, so reset then remove in Then.
$goneBefore = @($script:MockGoneIds)
$script:MockGoneIds = @()
$script:MockNative["close:111"] = @{ Out = '{"closed": true}';
  Then = { $script:MockGoneIds += @(4242) } }
$script:MockNative["close:222"] = '{"closed": true}'
$script:MockNative["close:444"] = '{"closed": true}'
$script:MockCloseCalls = 0
$script:MockWaitCalls = 0
$script:MockWaitSeen = @()
$script:MockWaitTimeouts = @()
$batch = @(
  @{ index = 1; hwnd = [uint64]111; pid = 4242; creation = $MockCreation; tag = "tagA" }
  @{ index = 2; hwnd = [uint64]222; pid = 4244; creation = $MockCreation; tag = "tagB" }
  @{ index = 3; hwnd = [uint64]333; pid = 4245; creation = $MockCreation; tag = "tagC" }
  @{ index = 4; hwnd = [uint64]444; pid = 4246; creation = $MockCreation; tag = "tagD" }
)
try {
  $got = Close-LiveHelpersExact $MockExe $batch ""
  $flat = @($got)
  if ($flat.Count -eq 4 -and $flat[0].result -eq "exited" -and
      $flat[1].result -eq "still-alive-after-5s" -and
      $flat[2].result -eq "absent-unexpected" -and
      $flat[3].result -eq "still-alive-after-5s" -and
      $flat[0].index -eq 1 -and $flat[3].index -eq 4) {
    Mock-Ok "batch-mixed-outcomes"
  } else { Mock-Bad "batch-mixed-outcomes" "got $($flat | ConvertTo-Json -Compress)" }
} catch { Mock-Bad "batch-mixed-outcomes" "$($_.Exception.Message)" }
if ($script:MockCloseCalls -eq 3) { Mock-Ok "batch-closes-all-present-helpers" }
else { Mock-Bad "batch-closes-all-present-helpers" "close calls=$($script:MockCloseCalls)" }
if ($script:MockWaitCalls -eq 1) { Mock-Ok "batch-single-wait-invocation" }
else { Mock-Bad "batch-single-wait-invocation" "wait calls=$($script:MockWaitCalls)" }
if ($script:MockWaitTimeouts.Count -eq 1 -and $script:MockWaitTimeouts[0] -eq 5) {
  Mock-Ok "batch-wait-timeout-5"
} else { Mock-Bad "batch-wait-timeout-5" "timeouts=$($script:MockWaitTimeouts -join ',')" }
$seenIds = @($script:MockWaitSeen | ForEach-Object { $_.MockPid })
if ($seenIds -contains 4242 -and $seenIds -contains 4244 -and $seenIds -contains 4246 -and
    -not ($seenIds -contains 4245) -and $seenIds.Count -eq 3) {
  Mock-Ok "batch-waits-exact-process-objects"
} else { Mock-Bad "batch-waits-exact-process-objects" "seen=$($seenIds -join ',')" }
$sameObj = $true
foreach ($o in $script:MockWaitSeen) {
  if (-not [object]::ReferenceEquals($o, $script:MockProcObjs[$o.MockPid])) { $sameObj = $false }
}
if ($sameObj) { Mock-Ok "batch-wait-same-object-references" }
else { Mock-Bad "batch-wait-same-object-references" "wait saw a re-obtained process object" }
$script:MockGoneIds = $goneBefore

# ---- 3c. batch isolation: refusal, inspect NoProcessFound, log failure ----
# Helper 1 (111): close ok. Helper 2 (555): inspect throws NoProcessFound
# (injected above) - that is NOT the OS lookup, so it must record error,
# never absent-unexpected.
# Helper 3 (666): close ok but its audit log step throws - recorded as
# logError on that helper only; helper 4 (777) still closes and waits.
$script:MockSnaps["555"] = (Mock-Snap 555 4247 $MockCreation "tagE" $MockExe $false)
$script:MockSnaps["666"] = (Mock-Snap 666 4248 $MockCreation "tagF" $MockExe $false)
$script:MockSnaps["777"] = (Mock-Snap 777 4249 $MockCreation "tagG" $MockExe $false)
$script:MockProcs[4247] = @{ Path = $MockExe; StartTime = $MockDt }
$script:MockProcs[4248] = @{ Path = $MockExe; StartTime = $MockDt }
$script:MockProcs[4249] = @{ Path = $MockExe; StartTime = $MockDt }
$script:MockInspectAbsent = @("555")
$script:MockNative["close:555"] = '{"closed": true}'
$script:MockNative["close:666"] = @{ Out = '{"closed": true}';
  Then = { $script:MockGoneIds += @(4248) } }
$script:MockNative["close:777"] = @{ Out = '{"closed": true}';
  Then = { $script:MockGoneIds += @(4249) } }
if ($null -eq $script:MockStepsInner) {
  $script:MockStepsInner = (Get-Command Write-LiveStep).ScriptBlock
}
function Write-LiveStep {
  param([string]$StepsFile, [string]$Name, $Data)
  if ($script:MockStepsThrowFor -contains $Data.tag) { throw "mock-log-failure-for-$($Data.tag)" }
  & $script:MockStepsInner $StepsFile $Name $Data
}
$script:MockStepsThrowFor = @("cleanup-3")
$script:MockWaitCalls = 0
$script:MockWaitSeen = @()
$goneBefore2 = @($script:MockGoneIds)
$script:MockGoneIds = @()
$isoSteps = Join-Path $MockRoot "iso.jsonl"
$batchIso = @(
  @{ index = 1; hwnd = [uint64]111; pid = 4242; creation = $MockCreation; tag = "tagA" }
  @{ index = 2; hwnd = [uint64]555; pid = 4247; creation = $MockCreation; tag = "tagE" }
  @{ index = 3; hwnd = [uint64]666; pid = 4248; creation = $MockCreation; tag = "tagF" }
  @{ index = 4; hwnd = [uint64]777; pid = 4249; creation = $MockCreation; tag = "tagG" }
)
$script:MockNative["close:111"] = @{ Out = '{"closed": true}';
  Then = { $script:MockGoneIds += @(4242) } }
$closeBeforeIso = $script:MockCloseCalls
try {
  $iso = Close-LiveHelpersExact $MockExe $batchIso $isoSteps
  $iso = @($iso)
  if ($iso.Count -eq 4 -and $iso[0].result -eq "exited" -and
      $null -ne $iso[1].error -and $iso[1].error -match "No process associated" -and $null -eq $iso[1].result -and
      $iso[2].result -eq "exited" -and $iso[2].logError -match "mock-log-failure-for-cleanup-3" -and
      $iso[3].result -eq "exited") {
    Mock-Ok "batch-isolates-refusal-inspectabsent-and-logfailure"
  } else { Mock-Bad "batch-isolates-refusal-inspectabsent-and-logfailure" "got $($iso | ConvertTo-Json -Compress)" }
} catch { Mock-Bad "batch-isolates-refusal-inspectabsent-and-logfailure" "$($_.Exception.Message)" }
$script:MockInspectAbsent = @()
$isoCloses = $script:MockCloseCalls - $closeBeforeIso
if ($isoCloses -eq 3) { Mock-Ok "batch-logfailure-still-closes-later-helpers" }
else { Mock-Bad "batch-logfailure-still-closes-later-helpers" "closes delta=$isoCloses" }
$script:MockStepsThrowFor = @()
$script:MockGoneIds = $goneBefore2
$script:MockWaitMode = "throw-unknown"
try {
  $unk = Close-LiveHelpersExact $MockExe $oneBatch ""
  $unk = @($unk)
  if ($null -ne $unk[0].error -and $unk[0].error -match "wait-failed" -and $null -eq $unk[0].result) {
    Mock-Ok "batch-unknown-wait-failure-is-error-not-success"
  } else { Mock-Bad "batch-unknown-wait-failure-is-error-not-success" "got $($unk | ConvertTo-Json -Compress)" }
} catch { Mock-Bad "batch-unknown-wait-failure-is-error-not-success" "$($_.Exception.Message)" }
$script:MockWaitMode = ""

# ---- 4. preimage roundtrip + mismatch refusals ----
$liveSettings = Join-Path $MockRoot "settings.json"
'{"revision":7,"core":{"inner_gap":8}}' | Set-Content -LiteralPath $liveSettings -Encoding utf8NoBOM
$origSettings = Join-Path $MockRoot "orig.json"
$spiFile = Join-Path $MockRoot "spi.json"
$steps = Join-Path $MockRoot "steps.jsonl"
try {
  $g = Save-LiveSettingsPreimage $liveSettings $origSettings $spiFile $steps
  $back = [IO.File]::ReadAllBytes($origSettings)
  $eq = ((Get-LiveBytesSha $back) -eq (Get-LiveBytesSha ([IO.File]::ReadAllBytes($liveSettings))))
  if ($eq) { Mock-Ok "preimage-roundtrip-bytes" } else { Mock-Bad "preimage-roundtrip-bytes" "copy differs" }
} catch { Mock-Bad "preimage-roundtrip-bytes" "$($_.Exception.Message)" }
try {
  $g2 = Save-LiveSettingsPreimage $liveSettings $origSettings $spiFile ""
  if ($g2.sha -eq $g.sha) { Mock-Ok "preimage-reuse" } else { Mock-Bad "preimage-reuse" "sha moved" }
} catch { Mock-Bad "preimage-reuse" "$($_.Exception.Message)" }
Add-Content -LiteralPath $liveSettings -Value " " -Encoding utf8NoBOM
Mock-Throws "preimage-refuses-live-drift" {
  Save-LiveSettingsPreimage $liveSettings $origSettings $spiFile ""
} "differ from group orig"
[IO.File]::WriteAllBytes($liveSettings, [IO.File]::ReadAllBytes($origSettings))
"garbage-not-json" | Set-Content -LiteralPath $origSettings -Encoding utf8NoBOM
Mock-Throws "preimage-refuses-corrupt-orig" {
  Save-LiveSettingsPreimage $liveSettings $origSettings $spiFile ""
} "do not parse as JSON"
[IO.File]::WriteAllBytes($origSettings, [IO.File]::ReadAllBytes($liveSettings))
Remove-Item -LiteralPath $spiFile -Force
Mock-Throws "preimage-requires-spi-file" {
  Save-LiveSettingsPreimage $liveSettings $origSettings $spiFile ""
} "spi preimage missing"
$script:MockSpi | ConvertTo-Json -Depth 6 -Compress |
  Set-Content -LiteralPath $spiFile -Encoding utf8NoBOM
$script:MockSpi = @{ arranging = 0; pen = 35; abm = "1" }
Mock-Throws "preimage-refuses-spi-drift" {
  Save-LiveSettingsPreimage $liveSettings $origSettings $spiFile ""
} "taskbar/SPI differs"
$script:MockSpi = @{ arranging = 1; pen = 35; abm = "1" }
try {
  $g = Save-LiveSettingsPreimage $liveSettings $origSettings $spiFile $steps
  Mock-Ok "preimage-restore-after-drift"
} catch { Mock-Bad "preimage-restore-after-drift" "$($_.Exception.Message)" }

# ---- 5. exposure short-circuits before any window call ----
try {
  $p = Test-LiveClientExposure 999 4242 "" "exposure-unproven"
  if ($null -eq $p) { Mock-Ok "exposure-null-without-rect" }
  else { Mock-Bad "exposure-null-without-rect" "returned a point" }
} catch { Mock-Bad "exposure-null-without-rect" "$($_.Exception.Message)" }

# ---- 6. serial admission gate ----
$ownerLog = Join-Path $MockRoot "owner.log"
'{"event":"visibility-transition","entries":[{"state":"observed","window":"tokA"}]}' |
  Set-Content -LiteralPath $ownerLog -Encoding utf8NoBOM
try {
  $tok = Wait-LiveObservedAdmission $ownerLog "" @() 1 5 "admit-1"
  if ($tok -eq "tokA") { Mock-Ok "admission-gates-single-token" }
  else { Mock-Bad "admission-gates-single-token" "got $tok" }
} catch { Mock-Bad "admission-gates-single-token" "$($_.Exception.Message)" }
Add-Content -LiteralPath $ownerLog -Value '{"event":"visibility-transition","entries":[{"state":"observed","window":"tokB"},{"state":"observed","window":"tokC"}]}' -Encoding utf8NoBOM
Mock-Throws "admission-parks-on-jump" {
  Wait-LiveObservedAdmission $ownerLog "" @("tokA") 2 1 "admit-jump"
} "observed jump"
Mock-Throws "token-map-refuses-duplicates" {
  Assert-LiveTokenMap @{ a = "t"; b = "t" } 2 ""
} "duplicate tokens"

# ---- 7. leg cleanup attempts every phase despite stop failure ----
# The fake repo root is created up front so the mandatory just-stop probe
# has a bound root in every leg test below.
$fakeRoot = Join-Path $MockRoot "repo"
New-Item -ItemType Directory -Force -Path $fakeRoot | Out-Null
"root = true" | Set-Content -LiteralPath (Join-Path $fakeRoot "mise.toml") -Encoding utf8NoBOM
$script:MockSnaps["111"] = (Mock-Snap 111 4242 $MockCreation "tagA" $MockExe $false)
$script:MockProcs[4242] = @{ Path = $MockExe; StartTime = $MockDt }
$script:MockGoneIds = @()
$script:MockNative = @{
  "close:111" = @{ Out = '{"closed": true}'; Then = { $script:MockGoneIds += @(4242) } }
  stop    = @{ Throw = "boom-stop" }
  restore = @{ Out = '{"restored": true}' }
  ready   = @{ Out = '{"ready": false}' }
}
$legSteps = Join-Path $MockRoot "leg.jsonl"
"drift" | Add-Content -LiteralPath $liveSettings -Encoding utf8NoBOM
$helpers = @(@{ index = 1; hwnd = [uint64]111; pid = 4242; creation = $MockCreation; tag = "tagA" })
try {
  Restore-LiveLegSafety $legSteps $helpers $MockExe $liveSettings $g $true "owner.exe" $fakeRoot
  Mock-Bad "leg-parks-on-stop-failure" "expected park throw"
} catch {
  if ("$($_.Exception.Message)" -match "leg-cleanup-uncertain" -and
      "$($_.Exception.Message)" -match "owner-stop") { Mock-Ok "leg-parks-on-stop-failure" }
  else { Mock-Bad "leg-parks-on-stop-failure" "$($_.Exception.Message)" }
}
$legText = Get-Content -LiteralPath $legSteps -Raw
foreach ($want in @("owner-restore", "ready-post-stop", "settings-post-leg",
    "taskbar-spi-post-leg", "just-stop")) {
  if ($legText -match $want) { Mock-Ok "leg-still-runs-$want" }
  else { Mock-Bad "leg-still-runs-$want" "phase missing after stop failure" }
}
$liveBack = Get-LiveBytesSha ([IO.File]::ReadAllBytes($liveSettings))
if ($liveBack -eq $g.sha) { Mock-Ok "leg-restores-settings-bytes" }
else { Mock-Bad "leg-restores-settings-bytes" "live differs from orig" }

# Real caller: only the absent (4245) and foreign (4243) helpers are
# anomalies; 111/4242 exits normally. The leg must park on those two
# anomalies, and neither may consume a close or a wait slot: exactly one
# close is issued and the one batched wait sees only the exited helper.
$script:MockNative["close:111"] = @{ Out = '{"closed": true}';
  Then = { $script:MockGoneIds += @(4242) } }
$script:MockNative["stop"] = @{ Out = '{"owner_exited": true}' }
$script:MockGoneIds = @(4245)
$legStepsM = Join-Path $MockRoot "legmixed.jsonl"
"drift" | Add-Content -LiteralPath $liveSettings -Encoding utf8NoBOM
$mixedHelpers = @(
  @{ index = 1; hwnd = [uint64]111; pid = 4242; creation = $MockCreation; tag = "tagA" }
  @{ index = 2; hwnd = [uint64]333; pid = 4245; creation = $MockCreation; tag = "tagC" }
  @{ index = 3; hwnd = [uint64]111; pid = 4243; creation = $MockCreation; tag = "tagA" }
)
$closeBeforeMixed = $script:MockCloseCalls
$script:MockWaitCalls = 0
$script:MockWaitSeen = @()
try {
  Restore-LiveLegSafety $legStepsM $mixedHelpers $MockExe $liveSettings $g $true "owner.exe" $fakeRoot
  Mock-Bad "leg-batched-helper-anomalies-park" "expected park throw"
} catch {
  $msg = "$($_.Exception.Message)"
  if ($msg -match "leg-cleanup-uncertain" -and $msg -match "helper-close") {
    Mock-Ok "leg-batched-helper-anomalies-park"
  } else { Mock-Bad "leg-batched-helper-anomalies-park" "$msg" }
}
$mixedCloses = $script:MockCloseCalls - $closeBeforeMixed
if ($mixedCloses -eq 1) { Mock-Ok "legmixed-one-close-only-exited-helper" }
else { Mock-Bad "legmixed-one-close-only-exited-helper" "close delta=$mixedCloses" }
$mixedSeen = @($script:MockWaitSeen | ForEach-Object { $_.MockPid })
if ($script:MockWaitCalls -eq 1 -and $mixedSeen.Count -eq 1 -and $mixedSeen[0] -eq 4242) {
  Mock-Ok "legmixed-one-wait-only-exited-helper"
} else { Mock-Bad "legmixed-one-wait-only-exited-helper" "wait calls=$($script:MockWaitCalls) seen=$($mixedSeen -join ',')" }
$legTextM = Get-Content -LiteralPath $legStepsM -Raw
$closeAnom = ([regex]::Matches($legTextM, "helper-close-anomaly")).Count
$hasAbsent = ($legTextM -match "absent-unexpected")
$hasForeign = ($legTextM -match "not the helper")
if ($closeAnom -ge 1 -and $hasAbsent -and $hasForeign) {
  Mock-Ok "leg-batched-helper-detail-steps"
} else {
  Mock-Bad "leg-batched-helper-detail-steps" "anom=$closeAnom absent=$hasAbsent foreign=$hasForeign"
}
$anomsText = $legTextM
if ($anomsText -match "close-anomalies" -and $anomsText -match "absent-unexpected" -and
    $anomsText -match "still-alive|not the helper") {
  Mock-Ok "leg-batched-helper-anomaly-records"
} else { Mock-Bad "leg-batched-helper-anomaly-records" "aggregate missing per-helper detail" }
$script:MockGoneIds = @()

# ---- 8. leg cleanup survives settings-restore failure ----
$badLive = Join-Path $MockRoot "no-such-dir" "settings.json"
$script:MockNative["stop"] = @{ Out = '{"owner_exited": true}' }
$legSteps2 = Join-Path $MockRoot "leg2.jsonl"
try {
  Restore-LiveLegSafety $legSteps2 @() $MockExe $badLive $g $true "owner.exe" $fakeRoot
  Mock-Bad "leg-parks-on-restore-failure" "expected park throw"
} catch {
  if ("$($_.Exception.Message)" -match "settings-restore") { Mock-Ok "leg-parks-on-restore-failure" }
  else { Mock-Bad "leg-parks-on-restore-failure" "$($_.Exception.Message)" }
}
$legText2 = Get-Content -LiteralPath $legSteps2 -Raw
if ($legText2 -match "owner-stop") { Mock-Ok "leg-still-stops-owner" }
else { Mock-Bad "leg-still-stops-owner" "owner phase skipped after restore failure" }

# ---- 8b. real caller: helper-close log failure still closes later helpers ----
# Restore-LiveLegSafety with helper 3's audit step throwing: phases must
# park with helper-close-log, native stop/restore/ready must still run,
# and all four helpers' closes must have executed regardless.
$script:MockStepsThrowFor = @("cleanup-3")
$script:MockNative["stop"] = @{ Out = '{"owner_exited": true}' }
$script:MockNative["close:555"] = @{ Out = '{"closed": true}';
  Then = { $script:MockGoneIds += @(4247) } }
$script:MockNative["close:666"] = @{ Out = '{"closed": true}';
  Then = { $script:MockGoneIds += @(4248) } }
$script:MockNative["close:777"] = @{ Out = '{"closed": true}';
  Then = { $script:MockGoneIds += @(4249) } }
$script:MockGoneIds = @()
$legStepsL = Join-Path $MockRoot "leglog.jsonl"
$closeBeforeLegL = $script:MockCloseCalls
$legMsg = ""
try {
  Restore-LiveLegSafety $legStepsL $batchIso $MockExe $liveSettings $g $true "owner.exe" $fakeRoot
  Mock-Bad "leglog-parks-on-helper-log-failure" "expected park throw"
} catch {
  $legMsg = "$($_.Exception.Message)"
  if ($legMsg -match "leg-cleanup-uncertain") { Mock-Ok "leglog-parks-on-helper-log-failure" }
  else { Mock-Bad "leglog-parks-on-helper-log-failure" "$legMsg" }
}
$legCloses = $script:MockCloseCalls - $closeBeforeLegL
if ($legCloses -eq 4) { Mock-Ok "leglog-closes-later-helpers-after-logfailure" }
else { Mock-Bad "leglog-closes-later-helpers-after-logfailure" "closes delta=$legCloses" }
if ($legMsg -match "helper-close-log") { Mock-Ok "leglog-records-helper-close-log-phase" }
else { Mock-Bad "leglog-records-helper-close-log-phase" "park phases: $legMsg" }
$script:MockStepsThrowFor = @()

# ---- 9. final cleanup: success, aggregate, location balance ----
$ledgerDir = Join-Path $MockRoot "session"
New-Item -ItemType Directory -Force -Path $ledgerDir | Out-Null
$outFile = Join-Path $MockRoot "final.json"
$beforeLoc = (Get-Location).Path
$script:MockMiseOut = "stopped clean"
$script:MockMiseExit = 0
try {
  $o = Invoke-LiveFinalCleanup $fakeRoot "owner.exe" $liveSettings $g @("helper.exe") $ledgerDir $outFile
  if ("$o" -match "LIVE-FINAL-CLEANUP-OK") { Mock-Ok "final-cleanup-ok" }
  else { Mock-Bad "final-cleanup-ok" "missing OK marker" }
} catch { Mock-Bad "final-cleanup-ok" "$($_.Exception.Message)" }
if ((Get-Location).Path -eq $beforeLoc) { Mock-Ok "final-balances-location" }
else { Mock-Bad "final-balances-location" "cwd moved" }
$script:MockMiseOut = "nope"
$script:MockMiseExit = 1
$outFile2 = Join-Path $MockRoot "final2.json"
try {
  Invoke-LiveFinalCleanup $fakeRoot "owner.exe" $liveSettings $g @("helper.exe") $ledgerDir $outFile2 | Out-Null
  Mock-Bad "final-aggregates-just-stop" "expected throw"
} catch {
  if ("$($_.Exception.Message)" -match "just-stop") { Mock-Ok "final-aggregates-just-stop" }
  else { Mock-Bad "final-aggregates-just-stop" "$($_.Exception.Message)" }
}
if (Test-Path -LiteralPath $outFile2) { Mock-Ok "final-evidence-always-written" }
else { Mock-Bad "final-evidence-always-written" "no OutFile after failure" }
$script:MockMiseOut = "stopped clean"
$script:MockMiseExit = 0
Mock-Throws "final-refuses-empty-names" {
  Invoke-LiveFinalCleanup $fakeRoot "owner.exe" $liveSettings $g @() $ledgerDir (Join-Path $MockRoot "never.json")
} "no owned names bound"
$neverEv = Get-Content -LiteralPath (Join-Path $MockRoot "never.json") -Raw | ConvertFrom-Json
if ($neverEv.just_stop_clean -eq $true -and $neverEv.settings_byte_equal -eq $true) {
  Mock-Ok "final-empty-names-still-stops-and-restores"
} else {
  Mock-Bad "final-empty-names-still-stops-and-restores" "stop/settings phases skipped"
}

# ---- 10. missing repo root still restores settings and writes evidence ----
$missingRoot = Join-Path $MockRoot "no-such-repo"
$outFile3 = Join-Path $MockRoot "final3.json"
try {
  Invoke-LiveFinalCleanup $missingRoot "owner.exe" $liveSettings $g @("helper.exe") $ledgerDir $outFile3 | Out-Null
  Mock-Bad "final-missing-root" "expected aggregate throw"
} catch {
  if ("$($_.Exception.Message)" -match "location") { Mock-Ok "final-missing-root" }
  else { Mock-Bad "final-missing-root" "$($_.Exception.Message)" }
}
if (Test-Path -LiteralPath $outFile3) {
  $ev3 = Get-Content -LiteralPath $outFile3 -Raw | ConvertFrom-Json
  if ($ev3.settings_restored -eq $true -and $ev3.owner_ready_false -eq $true) {
    Mock-Ok "final-missing-root-still-restores"
  } else {
    Mock-Bad "final-missing-root-still-restores" "restoration phases skipped"
  }
} else {
  Mock-Bad "final-missing-root-still-restores" "no evidence file"
}

# ---- 11. capture drift during SPI readback refuses ----
$driftLive = Join-Path $MockRoot "drift-settings.json"
'{"revision":9,"core":{"inner_gap":4}}' | Set-Content -LiteralPath $driftLive -Encoding utf8NoBOM
$script:MockDriftPath = $driftLive
Mock-Throws "preimage-refuses-capture-drift" {
  Save-LiveSettingsPreimage $driftLive (Join-Path $MockRoot "drift-orig.json") (Join-Path $MockRoot "drift-spi.json") ""
} "drifted during capture"
$script:MockDriftPath = ""

# ---- 12. failed step logging still invokes stop/restore/just ----
function Write-LiveStep { param([string]$StepsFile, [string]$Name, $Data) throw "mock-log-disk-full" }
$script:MockCalls = @()
$script:MockSnaps["111"] = (Mock-Snap 111 4242 $MockCreation "tagA" $MockExe $false)
$script:MockProcs[4242] = @{ Path = $MockExe; StartTime = $MockDt }
$script:MockGoneIds = @()
$script:MockNative = @{
  "close:111" = @{ Out = '{"closed": true}'; Then = { $script:MockGoneIds += @(4242) } }
  stop    = @{ Out = '{"owner_exited": true}' }
  restore = @{ Out = '{"restored": true}' }
  ready   = @{ Out = '{"ready": false}' }
}
$script:MockMiseOut = "stopped clean"
$script:MockMiseExit = 0
$logFailHelpers = @(@{ index = 1; hwnd = [uint64]111; pid = 4242; creation = $MockCreation; tag = "tagA" })
try {
  Restore-LiveLegSafety (Join-Path $MockRoot "logfail.jsonl") $logFailHelpers $MockExe $liveSettings $g $true "owner.exe" $fakeRoot
  Mock-Bad "leg-parks-on-log-failure" "expected park throw"
} catch {
  if ("$($_.Exception.Message)" -match "step-log") { Mock-Ok "leg-parks-on-log-failure" }
  else { Mock-Bad "leg-parks-on-log-failure" "$($_.Exception.Message)" }
}
foreach ($wantCall in @("native:stop", "native:restore", "native:ready")) {
  if ($script:MockCalls -contains $wantCall) { Mock-Ok "leg-log-fail-still-runs-$wantCall" }
  else { Mock-Bad "leg-log-fail-still-runs-$wantCall" "phase skipped: $($script:MockCalls -join ',')" }
}

Remove-Item -LiteralPath $MockRoot -Recurse -Force
Write-Output ("mock summary pass={0} fail={1}" -f $script:MockPass, $script:MockFail)
if ($script:MockFail -gt 0) { throw "windows-live-lib mock has $($script:MockFail) failures" }
Write-Output "LIVE-LIB-MOCK-OK"
