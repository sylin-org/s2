# Replace COM factories before loading the native code. This suite never opens WUA.
$ErrorActionPreference = 'Stop'
$source = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '../src/packages/wua_selected.ps1')
$source = $source.Replace('New-Object -ComObject Microsoft.Update.Session', '$fakeSession')
$source = $source.Replace('New-Object -ComObject Microsoft.Update.UpdateColl', '[Collections.ArrayList]::new()')
if ($source -match 'ComObject') { throw 'Unexpected COM activation' }
. ([scriptblock]::Create($source))

function New-TestUpdate($name) {
    return [pscustomobject]@{
        Identity = @{ UpdateID=$name; RevisionNumber=4 }
        Categories = @(); EulaAccepted=$true; IsHidden=$false; IsInstalled=$false
        InstallationBehavior = @{ RebootBehavior=0; CanRequestUserInput=$false; Impact=0 }
        BundledUpdates = @(); Title = 'fixture'
    }
}
$root = New-TestUpdate 'root'
$child = New-TestUpdate 'dependency'
$child.InstallationBehavior.RebootBehavior = 1
$root.BundledUpdates = @($child)
$targets = @(@{manager='wua'; name='root'; arch=''; origin='windows-update'
    installed_version='not_installed'; candidate_version='4'})
$pending = @($root, (New-TestUpdate 'unrelated'))
$probe = [pscustomobject]@{Online=$true}
$probe | Add-Member ScriptMethod Search {
    param($criteria)
    if ($this.Online) { throw 'Unexpected online search' }
    return @{ResultCode=2; Updates=$pending}
}
$state = @{ installs=0 }
$updateResult = [pscustomobject]@{RebootRequired=$true}
$updateResult | Add-Member ScriptMethod GetUpdateResult { return @{ResultCode=2} }
$worker = [pscustomobject]@{Updates=$null; ForceQuiet=$false; AllowSourcePrompts=$true}
$worker | Add-Member ScriptMethod Download { return @{ResultCode=2} }
$worker | Add-Member ScriptMethod Install {
    if ($this.Updates.Count -ne 1 -or $this.Updates[0] -ne $root) { throw 'Widened installation' }
    $state.installs++
    $root.IsInstalled=$true
    return $updateResult
}
$fakeSession = [pscustomobject]@{}
$fakeSession | Add-Member ScriptMethod CreateUpdateSearcher { return $probe }
$fakeSession | Add-Member ScriptMethod CreateUpdateDownloader { return $worker }
$fakeSession | Add-Member ScriptMethod CreateUpdateInstaller { return $worker }
$plan = Invoke-PinnedUpdate @{targets=$targets}
if (!$plan.reboot_required -or $plan.dependencies[0] -ne 'dependency@4' -or
    $plan.targets.Count -ne 1 -or $plan.blocked.Count) { throw 'Incorrect proof' }
function Assert-Refused {
    try { Invoke-PinnedUpdate @{execute=$plan} } catch {
        if ($_.Exception.Message -match 'drift|blocked') { return }
        throw
    }
    throw 'Unexpected success'
}
$root.Identity.RevisionNumber++
Assert-Refused
$root.Identity.RevisionNumber--
$child.Identity.RevisionNumber++
Assert-Refused
$child.Identity.RevisionNumber--
$root.EulaAccepted=$false
Assert-Refused
if ($state.installs -ne 0) { throw 'Unexpected installer dispatch' }
$root.EulaAccepted=$true
$readback = Invoke-PinnedUpdate @{execute=$plan}
if ($state.installs -ne 1 -or $readback.versions[0] -ne '4') { throw 'Missing exact readback' }
Write-Output 'WUA offline checks passed'
