# The fallback contains private record data. Create its security descriptor
# atomically and accept an existing directory only with the same user-only DACL.
$ErrorActionPreference = 'Stop'
function FrameworkPath([string]$path) {
    # Windows PowerShell uses .NET Framework. Compare parents in its normal
    # drive/UNC spelling even when the native caller supplies verbatim paths.
    if ($path.StartsWith('\\?\UNC\', [StringComparison]::OrdinalIgnoreCase)) {
        return '\\' + $path.Substring(8)
    }
    if ($path.StartsWith('\\?\') -and $path.Length -ge 7 -and
        $path[5] -eq ':' -and $path[6] -eq '\') { return $path.Substring(4) }
    return $path
}
try {
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $trusted = @($sid.Value, 'S-1-5-18', 'S-1-5-32-544')
    try {
        $installer = [Security.Principal.NTAccount]::new('NT SERVICE', 'TrustedInstaller')
        $trusted += $installer.Translate([Security.Principal.SecurityIdentifier]).Value
    } catch { }
    $section = [Security.AccessControl.AccessControlSections]'Owner,Access'
    $dir = [IO.DirectoryInfo]::new((FrameworkPath $env:KPOPPER_CACHE_PARENT))
    $anchor = [IO.DirectoryInfo]::new((FrameworkPath $env:KPOPPER_CACHE_ANCHOR))
    $child = [IO.DirectoryInfo]::new([IO.Path]::Combine($dir.FullName, 'kpopper-native'))
    $insideProfile = $false
    while ($null -ne $dir) {
        if ($dir.FullName -eq $anchor.FullName) { $insideProfile = $true }
        if (-not $dir.Exists -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw ('missing or redirected parent: ' + $dir.FullName)
        }
        $security = $dir.GetAccessControl($section)
        $raw = [Security.AccessControl.RawSecurityDescriptor]::new($security.GetSecurityDescriptorBinaryForm(), 0)
        if ($null -eq $raw.DiscretionaryAcl -or $raw.Owner.Value -notin $trusted) {
            throw ('untrusted parent owner or absent DACL: ' + $dir.FullName + ' ' + $raw.Owner.Value)
        }
        foreach ($ace in $raw.DiscretionaryAcl) {
            if ($ace.AceType -eq 'AccessDenied') { continue }
            if ($ace.AceType -ne 'AccessAllowed') { throw ('unsupported parent ACE: ' + $ace.AceType) }
            if ($ace.SecurityIdentifier.Value -in $trusted -or
                ($ace.AceFlags -band [Security.AccessControl.AceFlags]::InheritOnly)) { continue }
            # DELETE_CHILD, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_WRITE/ALL
            # and write attributes can replace or redirect a protected child.
            if ($ace.AccessMask -band 0x500D0140) {
                throw ('replaceable parent: ' + $dir.FullName + ' ' + $ace.SecurityIdentifier.Value + ' mask ' + $ace.AccessMask)
            }
        }
        $dir = $dir.Parent
    }
    if (-not $insideProfile) { throw 'temp directory is outside the selected user profile' }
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
    if (-not $child.Exists -or ($child.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'missing or redirected cache directory' }
    $actual = $child.GetAccessControl($section)
    $raw = [Security.AccessControl.RawSecurityDescriptor]::new($actual.GetSecurityDescriptorBinaryForm(), 0)
    if ($raw.Owner.Value -ne $sid.Value -or -not $actual.AreAccessRulesProtected -or
        $null -eq $raw.DiscretionaryAcl -or $raw.DiscretionaryAcl.Count -ne 1) { throw 'cache owner or protected DACL does not match' }
    $ace = $raw.DiscretionaryAcl[0]
    $flags = [Security.AccessControl.AceFlags]'ContainerInherit,ObjectInherit'
    if ($ace.AceType -ne 'AccessAllowed' -or $ace.SecurityIdentifier.Value -ne $sid.Value -or
        $ace.AceFlags -ne $flags -or $ace.AccessMask -ne [int][Security.AccessControl.FileSystemRights]::FullControl) { throw 'cache ACE is not the expected user-only grant' }
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
