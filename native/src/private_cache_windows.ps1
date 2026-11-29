# The fallback contains private record data. Create its security descriptor
# atomically and accept an existing directory only with the same user-only DACL.
$ErrorActionPreference = 'Stop'
try {
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $trusted = @($sid.Value, 'S-1-5-18', 'S-1-5-32-544')
    try {
        $installer = [Security.Principal.NTAccount]::new('NT SERVICE', 'TrustedInstaller')
        $trusted += $installer.Translate([Security.Principal.SecurityIdentifier]).Value
    } catch { }
    $section = [Security.AccessControl.AccessControlSections]'Owner,Access'
    $dir = [IO.DirectoryInfo]::new($env:KPOPPER_CACHE_PARENT)
    $anchor = [IO.DirectoryInfo]::new($env:KPOPPER_CACHE_ANCHOR)
    $child = [IO.DirectoryInfo]::new([IO.Path]::Combine($dir.FullName, 'kpopper-native'))
    $insideProfile = $false
    while ($null -ne $dir) {
        if ($dir.FullName -eq $anchor.FullName) { $insideProfile = $true }
        if (-not $dir.Exists -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
        $security = $dir.GetAccessControl($section)
        $raw = [Security.AccessControl.RawSecurityDescriptor]::new($security.GetSecurityDescriptorBinaryForm(), 0)
        if ($null -eq $raw.DiscretionaryAcl -or $raw.Owner.Value -notin $trusted) { exit 1 }
        foreach ($ace in $raw.DiscretionaryAcl) {
            if ($ace.AceType -eq 'AccessDenied') { continue }
            if ($ace.AceType -ne 'AccessAllowed') { exit 1 }
            if ($ace.SecurityIdentifier.Value -in $trusted -or
                ($ace.AceFlags -band [Security.AccessControl.AceFlags]::InheritOnly)) { continue }
            # DELETE_CHILD, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_WRITE/ALL
            # and write attributes can replace or redirect a protected child.
            if ($ace.AccessMask -band 0x500D0140) { exit 1 }
        }
        $dir = $dir.Parent
    }
    if (-not $insideProfile) { exit 1 }
    $expected = [Security.AccessControl.DirectorySecurity]::new()
    $expected.SetOwner($sid)
    $expected.SetAccessRuleProtection($true, $false)
    $inherit = [Security.AccessControl.InheritanceFlags]'ContainerInherit,ObjectInherit'
    $rule = [Security.AccessControl.FileSystemAccessRule]::new($sid, 'FullControl', $inherit, 'None', 'Allow')
    $expected.AddAccessRule($rule)
    if (-not $child.Exists) {
        if ($env:KPOPPER_CACHE_CREATE -ne '1') { exit 0 }
        $child.Create($expected)
    }
    $child.Refresh()
    if (-not $child.Exists -or ($child.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
    $actual = $child.GetAccessControl($section)
    $raw = [Security.AccessControl.RawSecurityDescriptor]::new($actual.GetSecurityDescriptorBinaryForm(), 0)
    if ($raw.Owner.Value -ne $sid.Value -or -not $actual.AreAccessRulesProtected -or
        $null -eq $raw.DiscretionaryAcl -or $raw.DiscretionaryAcl.Count -ne 1) { exit 1 }
    $ace = $raw.DiscretionaryAcl[0]
    $flags = [Security.AccessControl.AceFlags]'ContainerInherit,ObjectInherit'
    if ($ace.AceType -ne 'AccessAllowed' -or $ace.SecurityIdentifier.Value -ne $sid.Value -or
        $ace.AceFlags -ne $flags -or $ace.AccessMask -ne [int][Security.AccessControl.FileSystemRights]::FullControl) { exit 1 }
    exit 0
} catch { exit 1 }
