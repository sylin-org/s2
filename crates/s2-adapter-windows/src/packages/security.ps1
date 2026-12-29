$ErrorActionPreference = 'Stop'
$security = '0fa1201d-4330-4fa8-8ae9-b877473b6441'
$session = New-Object -ComObject Microsoft.Update.Session
$search = $session.CreateUpdateSearcher()
$search.Online = $apply
$result = $search.Search("IsInstalled=0 and IsHidden=0 and Type='Software' and CategoryIDs contains '$security'")
if ($result.ResultCode -ne 2) { throw 'Incomplete Windows Update search' }
$selected = New-Object -ComObject Microsoft.Update.UpdateColl
foreach ($item in $result.Updates) {
    $categories = @($item.Categories | Where-Object { $_.Type -eq 'UpdateClassification' })
    if ($categories.Count -ne 1 -or $categories[0].CategoryID -ne $security) {
        throw 'Unexpected Windows Update classification'
    }
    if ($apply -and (!$item.EulaAccepted -or $item.InstallationBehavior.CanRequestUserInput)) {
        throw 'Security update requires operator consent'
    }
    [void] $selected.Add($item)
}
Write-Output $selected.Count
if (!$apply -or !$selected.Count) { exit 0 }
$download = $session.CreateUpdateDownloader()
$download.Updates = $selected
if ($download.Download().ResultCode -ne 2) { throw 'Windows security download incomplete' }
$install = $session.CreateUpdateInstaller()
$install.Updates = $selected
$install.AllowSourcePrompts = $false
$install.ForceQuiet = $true
if ($install.Install().ResultCode -ne 2) { throw 'Windows security install incomplete' }
