# Quick Start Guide

## First Run

1. Build and install DriveWipe (see [installation.md](installation.md))
2. Run with root/admin privileges

## CLI Basics

### List drives

```bash
sudo drivewipe list
```

Shows all detected drives with model, capacity, interface type, and health status.

### Wipe a drive

```bash
sudo drivewipe wipe --device /dev/sda --method dod-short
```

DriveWipe will:
1. Display drive details and wipe method info
2. Ask you to confirm by typing the device path
3. Run a 3-second countdown
4. Execute the wipe with live progress
5. Generate a JSON report automatically

### Verify a wipe

```bash
sudo drivewipe verify --device /dev/sda --pattern zero
```

### Check drive health

```bash
sudo drivewipe health /dev/sda
```

## TUI

Launch the interactive terminal UI — this is what a bare `drivewipe` does on a
terminal:

```bash
sudo drivewipe
```

Navigate with arrow keys, Enter to select, Esc to go back. The main menu provides access to all features:
- Secure Wipe
- Drive Health
- Forensic Analysis
- Settings

Builds with the optional `drive-tools` feature also show Drive Clone and
Partition Manager.

On Linux the live-environment screens (HPA/DCO Manager, ATA Security, Kernel
Module Status, Live Dashboard) are also available.

### Keyboard shortcuts
- `Ctrl-L` — Toggle keyboard lock (prevents accidental input)
- `?` — Help screen
- `q` — Quit (from main menu)
- `1`-`9`, `0` — Open the menu entry with that number

## GUI

Launch the graphical interface:

```bash
sudo drivewipe --gui
```

Point-and-click access to all features with the same main menu layout as the TUI.

## Common Workflows

### Wipe and verify with report

```bash
sudo drivewipe wipe --device /dev/sda --method dod-short --verify true
```

### Batch wipe multiple drives

```bash
sudo drivewipe queue add --device /dev/sda --method dod-short
sudo drivewipe queue add --device /dev/sdb --method zero
sudo drivewipe queue start --parallel 2
```

### Check a report

Every report is signed. Check one, and that it was signed by your key:

```bash
drivewipe signing-key        # on the machine that wipes: prints its key ID
drivewipe verify-report --input report.json --trusted-key <key ID>
```

### Pre-wipe health check then wipe

```bash
sudo drivewipe health --device /dev/sda
sudo drivewipe wipe --device /dev/sda --method drivewipe-secure-hdd
```

### Clone a drive before wiping

Needs a build with `--features drive-tools`:

```bash
sudo drivewipe clone --source /dev/sda --target /dev/sdb --mode block
sudo drivewipe wipe --device /dev/sda --method zero
```
