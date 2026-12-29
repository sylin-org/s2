# Exercise the embedded WUA script against in-memory objects only.
$ErrorActionPreference = 'Stop'
$source = Get-Content -LiteralPath (Join-Path $PSScriptRoot '../src/packages/security.ps1') -Raw
$source = $source.Replace('New-Object -ComObject Microsoft.Update.Session', '$fakeSession')
$source = $source.Replace('New-Object -ComObject Microsoft.Update.UpdateColl', '$collection')
if ($source -match 'New-Object|ComObject') { throw 'Unexpected COM activation' }
$selector = [scriptblock]::Create($source.Replace('exit 0', 'return'))
$classification = '0fa1201d-4330-4fa8-8ae9-b877473b6441'
$item = [pscustomobject]@{
    Categories = @([pscustomobject]@{ Type='UpdateClassification'; CategoryID=$classification })
    EulaAccepted = $false
}
$response = [pscustomobject]@{ ResultCode=2; Updates=@($item) }
$fakeSearch = [pscustomobject]@{ Online=$true }
$fakeSearch | Add-Member ScriptMethod Search {
    param($filter)
    if ($filter -ne "IsInstalled=0 and IsHidden=0 and Type='Software' and CategoryIDs contains '$classification'") {
        throw 'Incorrect criteria'
    }
    return $response
}
$fakeSession = [pscustomobject]@{}
$fakeSession | Add-Member ScriptMethod CreateUpdateSearcher { return $fakeSearch }
$collection = [Collections.ArrayList]::new()
$apply = $false
if ((& $selector) -ne 1 -or $fakeSearch.Online -or $collection.Count -ne 1) {
    throw 'Cached preview failed'
}

function Assert-SelectorDenial([string]$reason) {
    $collection.Clear()
    try { & $selector } catch {
        if ($_.Exception.Message -eq $reason) { return }
        throw
    }
    throw "Unexpected success for $reason"
}
$response.ResultCode = 3
Assert-SelectorDenial 'Incomplete Windows Update search'
$response.ResultCode = 2
$item.Categories[0].CategoryID = 'unrelated'
Assert-SelectorDenial 'Unexpected Windows Update classification'
$item.Categories[0].CategoryID = $classification
$apply = $true
Assert-SelectorDenial 'Security update requires operator consent'
Write-Output 'Windows Update selection checks passed'
