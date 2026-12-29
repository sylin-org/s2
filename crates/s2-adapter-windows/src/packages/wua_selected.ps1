$ErrorActionPreference = 'Stop'

function Read-PendingIndex($items) {
    $index = @{}
    foreach ($item in $items) {
        $id = $item.Identity.UpdateID.ToLowerInvariant()
        if (!$id -or $index.ContainsKey($id)) { throw 'AmbiguousIdentity in WUA search' }
        $security = @($item.Categories | Where-Object {
            $_.Type -eq 'UpdateClassification' -and $_.CategoryID -eq '0fa1201d-4330-4fa8-8ae9-b877473b6441'
        }).Count -gt 0
        $origin = if ($security) { 'security' } else { 'windows-update' }
        $record = @{
            id = "wua:$id"; manager = 'wua'; name = $id; arch = ''; origin = $origin
            version = 'not_installed'; available_version = [string]$item.Identity.RevisionNumber
            summary = $item.Title; update_available = $true; security = $security
        }
        $index[$id] = @{ row = $record; native = $item }
    }
    return $index
}

function Add-BundleProof($item, $state, $stack) {
    $id = $item.Identity.UpdateID.ToLowerInvariant()
    $revision = [string]$item.Identity.RevisionNumber
    if (!$id -or !$revision -or $stack.ContainsKey($id)) { throw 'Incomplete WUA bundle identity' }
    $stack[$id] = $true
    $pin = "$id@$revision"
    if ($stack.Count -gt 1) { [void]$state.dependencies.Add($pin) }
    $behavior = $item.InstallationBehavior
    if ($null -eq $behavior -or $null -eq $behavior.RebootBehavior) { throw 'Missing WUA behavior' }
    if ($behavior.CanRequestUserInput -or $item.IsHidden -or !$item.EulaAccepted) {
        [void]$state.blocked.Add("$pin requires operator intervention")
    }
    if ($behavior.RebootBehavior -eq 1) { $state.reboot = $true }
    elseif ($behavior.RebootBehavior -ne 0 -and $state.reboot -ne $true) { $state.reboot = $null }
    $children = $item.BundledUpdates
    if ($null -eq $children) { throw 'No WUA bundle evidence' }
    "$pin/$($behavior.RebootBehavior)/$($children.Count)"
    foreach ($child in $children) { Add-BundleProof $child $state $stack }
    $stack.Remove($id)
}

function New-PinnedPlan($index, $targets) {
    if (!$targets.Count) { throw 'Empty WUA transaction' }
    $seen = @{}
    $state = @{ dependencies = New-Object Collections.ArrayList; blocked = New-Object Collections.ArrayList; reboot = $false }
    $proof = foreach ($target in $targets) {
        $entry = $index[$target.name]
        $row = $entry.row
        if (!$entry -or $seen.ContainsKey($target.name) -or
            $target.manager -cne 'wua' -or $target.arch -cne $row.arch -or
            $target.installed_version -cne $row.version -or $target.origin -cne $row.origin -or
            $target.candidate_version -cne $row.available_version) { throw 'WUA candidate drift' }
        $seen[$target.name] = $true
        if ($targets.Count -gt 1 -and $entry.native.InstallationBehavior.Impact -eq 2) {
            [void]$state.blocked.Add("$($target.name) requires exclusive installation")
        }
        (Add-BundleProof $entry.native $state @{}) -join ';'
    }
    return @{targets = @($targets); proof = @($proof); blocked = $state.blocked.ToArray()
        dependencies = $state.dependencies.ToArray(); reboot_required = $state.reboot}
}

function Get-VerifiedCollection($index, $expected) {
    $fresh = New-PinnedPlan $index $expected.targets
    if ($fresh.blocked.Count -or $expected.blocked.Count -or
        $fresh.reboot_required -ne $expected.reboot_required -or
        ($fresh.proof -join '|') -cne ($expected.proof -join '|') -or
        ($fresh.dependencies -join '|') -cne ($expected.dependencies -join '|')) {
        throw 'WUA bundle drift or blocked transaction'
    }
    $selected = New-Object -ComObject Microsoft.Update.UpdateColl
    foreach ($target in $expected.targets) {
        [void]$selected.Add($index[$target.name].native)
    }
    return ,$selected
}

function Search-Updates($searcher, $criteria) {
    $result = $searcher.Search($criteria)
    if ($result.ResultCode -ne 2) { throw 'Incomplete WUA search' }
    return ,$result.Updates
}

function Read-InstalledVersions($installed, $targets) {
    $versions = New-Object Collections.ArrayList
    foreach ($target in $targets) {
        $matchesFound = @($installed | Where-Object {
            $_.Identity.UpdateID -eq $target.name -and $_.IsInstalled -and
            [string]$_.Identity.RevisionNumber -ceq $target.candidate_version
        })
        $version = if ($matchesFound.Count -eq 1) { [string]$matchesFound[0].Identity.RevisionNumber }
        [void]$versions.Add($version)
    }
    return ,$versions.ToArray()
}

function Invoke-PinnedUpdate($request) {
    $session = New-Object -ComObject Microsoft.Update.Session
    $search = $session.CreateUpdateSearcher()
    $search.Online = $false
    $criteria = "IsInstalled=0 and IsHidden=0 and Type='Software'"
    $index = Read-PendingIndex (Search-Updates $search $criteria)
    if ($request.inventory) { return ,@($index.Values | ForEach-Object { $_.row }) }
    if (!$request.execute) { return New-PinnedPlan $index $request.targets }

    $expected = $request.execute
    $download = $session.CreateUpdateDownloader()
    $download.Updates = Get-VerifiedCollection $index $expected
    if ($download.Download().ResultCode -ne 2) { throw 'Incomplete WUA download' }
    $installer = $session.CreateUpdateInstaller()
    $fresh = Read-PendingIndex (Search-Updates $search $criteria)
    $installer.Updates = Get-VerifiedCollection $fresh $expected
    $installer.AllowSourcePrompts = $false
    $installer.ForceQuiet = $true
    $result = $installer.Install()
    $installed = Search-Updates $search "IsInstalled=1 and Type='Software'"
    $versions = Read-InstalledVersions $installed $expected.targets
    for ($i = 0; $i -lt $versions.Count; $i++) {
        if ($result.GetUpdateResult($i).ResultCode -ne 2) { $versions[$i] = $null }
    }
    return @{ versions = $versions; reboot_required = $result.RebootRequired }
}

if ($MyInvocation.InvocationName -ne '.') {
    [Console]::InputEncoding = New-Object Text.UTF8Encoding($false)
    [Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)
    $request = [Console]::In.ReadToEnd() | ConvertFrom-Json
    $reply = Invoke-PinnedUpdate $request
    [Console]::WriteLine((ConvertTo-Json -InputObject $reply -Depth 12 -Compress))
}
