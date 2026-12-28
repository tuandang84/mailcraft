<# Verify the compiled MSI's persistent mailbox location and safe update/upgrade policy. #>
param([Parameter(Mandatory = $true)] [string] $Msi)
$ErrorActionPreference = 'Stop'

$installer = New-Object -ComObject WindowsInstaller.Installer
$database = $installer.OpenDatabase((Resolve-Path -LiteralPath $Msi).Path, 0)

function Read-MsiRows([string] $Query, [int] $Columns) {
  $view = $database.OpenView($Query)
  [void] $view.Execute()
  try {
    while ($record = $view.Fetch()) {
      $values = @()
      for ($index = 1; $index -le $Columns; $index++) { $values += $record.StringData($index) }
      Write-Output -NoEnumerate $values
    }
  } finally { [void] $view.Close() }
}

$properties = @{}
Read-MsiRows 'SELECT `Property`, `Value` FROM `Property`' 2 | ForEach-Object { $properties[$_[0]] = $_[1] }
if ($properties['DEFAULTDATADIR'] -ne 'D:\Mailcraft\Data') { throw 'The MSI default mailbox directory is wrong.' }
$desktop = @{}
Read-MsiRows 'SELECT `Name`, `Arguments` FROM `Shortcut` WHERE `Directory_` = ''DesktopFolder''' 2 | ForEach-Object { $desktop[($_[0] -split '\|')[-1]] = $_[1] }
if (-not $desktop.ContainsKey('MailCraft') -or $desktop['MailCraft Archive'] -ne '--archive-only "[MAILCRAFTDATADIR]\Archive\MailCraft.sqlite" "[MAILCRAFTDATADIR]\Archive\Archive.sqlite"') { throw 'Missing or incorrect desktop shortcuts.' }
if ($properties['DISABLEAUTOMATICUPDATES'] -ne '1') { throw 'The MSI must keep automatic updates disabled by default.' }

$environment = @(Read-MsiRows 'SELECT `Name`, `Value` FROM `Environment` WHERE `Environment` = ''MailcraftDataDirectoryEnvironment''' 2)
if ($environment.Count -ne 1 -or $environment[0][0] -notmatch '^\*?=?\*?MAILCRAFT_DATA_DIR$' -or $environment[0][0] -notmatch '\*' -or $environment[0][1] -ne '[MAILCRAFTDATADIR]') {
  throw 'The MSI must persist the mailbox directory machine-wide without removing it on uninstall.'
}

$registry = @(Read-MsiRows 'SELECT `Root`, `Key`, `Name`, `Value` FROM `Registry` WHERE `Component_` = ''MailcraftUpdatePolicy''' 4)
if ($registry.Count -ne 1 -or $registry[0][0] -ne '2' -or $registry[0][1] -ne 'Software\Policies\MailCraft' -or $registry[0][2] -ne 'DisableAutomaticUpdates' -or $registry[0][3] -ne '#1') {
  throw 'The MSI does not install the machine update policy read by MailCraft.'
}
$policy = @(Read-MsiRows 'SELECT `Condition` FROM `Component` WHERE `Component` = ''MailcraftUpdatePolicy''' 1)
if ($policy.Count -ne 1 -or $policy[0][0] -ne 'DISABLEAUTOMATICUPDATES = 1') { throw 'The MSI update policy condition is wrong.' }

$sequence = @{}
Read-MsiRows 'SELECT `Action`, `Sequence` FROM `InstallExecuteSequence`' 2 | ForEach-Object { $sequence[$_[0]] = [int] $_[1] }
if (-not ($sequence['AppSearch'] -lt $sequence['ReuseDataDirectory'] -and $sequence['ReuseDataDirectory'] -lt $sequence['DefaultDataDirectory'] -and $sequence['DefaultDataDirectory'] -lt $sequence['CostFinalize'])) { throw 'Saved data directory must be selected before the fallback.' }
if (-not $sequence.ContainsKey('RemoveExistingProducts') -or $sequence['RemoveExistingProducts'] -le $sequence['InstallInitialize'] -or $sequence['RemoveExistingProducts'] -ge $sequence['ProcessComponents']) {
  throw 'The old product must be removed before new shared components are installed.'
}

Write-Output 'Verified MSI: D:\Mailcraft\Data default, persistent setting, automatic updates disabled, safe upgrade sequence.'
