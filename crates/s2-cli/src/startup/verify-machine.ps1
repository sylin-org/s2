$ErrorActionPreference = 'Stop'
$path = $env:S2_VERIFY_MACHINE_EXE
if ($path -notmatch '^[A-Za-z]:\\' -or $path.Substring(2).Contains(':') -or
    [IO.Path]::GetFullPath($path) -ne $path -or [IO.DriveInfo]::new($path.Substring(0,3)).DriveType -ne 'Fixed') {
    throw 'Machine executable must be on a local fixed drive'
}
$trusted = @('S-1-5-18','S-1-5-32-544','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
$parts = [Collections.Generic.Stack[string]]::new()
for ($p = $path; $p; $p = [IO.Path]::GetDirectoryName($p)) { $parts.Push($p) }
foreach ($p in $parts) {
    $attributes = [IO.File]::GetAttributes($p)
    if ($attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Reparse point at $p" }
    if ($p -eq $path) {
        $acl = [IO.File]::GetAccessControl($p)
    } else {
        $acl = [IO.Directory]::GetAccessControl($p)
    }
    $sd = [Security.AccessControl.RawSecurityDescriptor]::new($acl.GetSecurityDescriptorBinaryForm(),0)
    if ($sd.Owner.Value -notin $trusted -or $null -eq $sd.DiscretionaryAcl) { throw "Unprotected ownership or ACL at $p" }
    # Generic write/all, owner/DACL changes, delete, delete-child, data,
    # append, attributes and EA. A normal drive root permits creating
    # unrelated directories, which cannot replace this existing child.
    $mask = 0x500D0156
    if ($p.Length -eq 3) { $mask = $mask -band (-bnot 4) }
    foreach ($ace in $sd.DiscretionaryAcl) {
        if ($ace.AceFlags.HasFlag([Security.AccessControl.AceFlags]::InheritOnly)) { continue }
        if ($ace -isnot [Security.AccessControl.QualifiedAce]) { throw "Unsupported ACL at $p" }
        if ($ace.AceQualifier -eq 'AccessAllowed' -and $ace.SecurityIdentifier.Value -notin $trusted -and ($ace.AccessMask -band $mask)) {
            throw "Unprivileged write access at $p"
        }
    }
}
