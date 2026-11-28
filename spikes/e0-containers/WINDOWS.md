# E0 on Windows: instructions for the person running it

Thank you for doing this. It takes about half a day, most of it waiting. You run a set of timing tests and send back what they write down.
**Nothing here has been run on Windows yet** (the scripts were written on a Mac), so if a step fails, do not fight it: write down what you
typed and what it said, skip to the next step, and tell us. A failing step is also a useful result.

## What this is for

Doze Containers will run containers on Windows through WSL 2, or through its own small Hyper-V VM. The plan (PLAN.md 4.3 and 11.1) cannot choose
between them yet, because **nothing has been measured on Windows**. These tests measure how a container engine behaves inside WSL 2: how fast a
stopped service answers after the machine has been idle, how much memory WSL keeps, how slow files on `C:` are, whether `localhost` works,
and whether Windows can resolve a `.doze` name served from inside WSL.

## What it changes on your PC, and how to undo it

| Changes | Undo |
|---|---|
| Installs the WSL 2 feature and an Ubuntu 24.04 distribution (about 2 GB) | `wsl --unregister Ubuntu-24.04` (deletes the distribution and everything in it) |
| Installs Docker's engine **inside Ubuntu** (not on Windows) | goes with the distribution |
| Creates and removes containers named `doze-xp-*` | cleanup command in step 9 |
| Step 7 adds one temporary DNS rule for `.doze` (needs admin) | one command in step 9 |

It does not install anything else on Windows, does not touch your files, and sends nothing anywhere. **If Docker Desktop is installed, quit it
first** (it takes over WSL integration and would skew the numbers).

## What you need

Windows 11 (or Windows 10 22H2), virtualization turned on in the BIOS or UEFI (the first script tells you), 16 GB of RAM or more, 20 GB free
disk, and administrator rights for steps 2 and 7. Close heavy programs while the tests run.

## Steps

**0. Get the files.** Until the branch is pushed, the owner sends a zip of the `spikes/e0-containers` folder. Unzip it to `C:\e0\`.

**1. Record the machine (PowerShell, no admin).**
```
cd C:\e0\windows
powershell -ExecutionPolicy Bypass -File .\collect-info.ps1 -Label <your-name>
```
It writes `..\results\machine-<your-name>.json` and prints it. It only reads. Look at `virtualization_enabled_in_firmware`: if it says `False`,
turn it on in the BIOS before going on.

**2. Install WSL 2 and Ubuntu (PowerShell as administrator).**
```
wsl --install -d Ubuntu-24.04
```
Reboot if asked, open "Ubuntu 24.04" from the Start menu and make a username and password. Then, in PowerShell: `wsl --update` and
`wsl --version` (write the version down).

**3. Install the tools inside Ubuntu.** In the Ubuntu window:
```
sudo apt update && sudo apt install -y python3 git docker.io
sudo usermod -aG docker $USER
exit
```
Open Ubuntu again, then check: `docker version` shows a client and a server. If the server is missing: `sudo service docker start` (newer WSL
versions use systemd and start it for you). Check `python3 --version` is 3.9 or newer.

**4. Put the test folder on Ubuntu's own disk.** In Ubuntu:
```
mkdir -p ~/e0 && cp -r /mnt/c/e0/* ~/e0/ && cd ~/e0
./collect-info.sh <your-name>
```
(`collect-info.sh` records Linux-side facts. If it prints errors, carry on.)

**5. Start the memory sampler.** In a separate PowerShell window, leave this running for the whole session (Ctrl-C at the end):
```
cd C:\e0\windows
powershell -ExecutionPolicy Bypass -File .\watch-vmmem.ps1 -Label <your-name>
```
It writes the WSL VM's memory every 5 seconds to `..\results\vmmem-<your-name>.csv`.

**6. The measurements (in Ubuntu, in `~/e0`).** Use your own name as the label. Do not use the PC while these run.

a. A stopped service restarted with the VM awake (15 to 25 minutes, including the first image pulls):
```
python3 x2_wake.py /var/run/docker.sock <your-name> 15 6 valkey,nginx,postgres,node
```
b. Start after idle gaps from 0.2 s to 75 s (about 10 minutes). This is the measurement that found a 150 to 300 ms extra cost on macOS:
```
python3 x2d_knee.py /var/run/docker.sock <your-name> 2 valkey
```
c. Longer idle, by hand. Stop everything (`docker ps -q | xargs -r docker stop`), close every Ubuntu window, and wait 5 minutes. In PowerShell:
```
wsl -l --running                      # is the VM still running? write it down
Measure-Command { wsl -d Ubuntu-24.04 -e sh -c "docker run --rm alpine true" }    # time to first container after the idle wait
```
Do the same after 30 minutes. Then the cold case: `wsl --shutdown`, then run the `Measure-Command` line three times. Write all times down.

d. Bind mounts, `C:` against Ubuntu's disk (10 to 20 minutes each):
```
python3 x3_mounts.py /var/run/docker.sock <your-name>-ext4 3          # run from ~/e0 (Ubuntu's disk)
mkdir -p /mnt/c/e0run && cp -r ~/e0/* /mnt/c/e0run/ && cd /mnt/c/e0run
python3 x3_mounts.py /var/run/docker.sock <your-name>-cdrive 3        # the same test with the files on C:
```
e. Published ports from inside Ubuntu: `cd ~/e0 && python3 x5_ports.py /var/run/docker.sock <your-name>`.
Then from Windows: in Ubuntu start `docker run -d --name doze-xp-web -p 18080:80 nginx:alpine`, and in PowerShell run this 20 times and write
down the typical numbers (the first is `time_connect`, the second `time_total`, in seconds):
```
curl.exe -s -o NUL -w "%{time_connect} %{time_total}\n" http://localhost:18080
```
Note whether Windows showed a firewall prompt, and whether `localhost` worked at all.

f. Sleep and resume (a desktop PC is fine): with `doze-xp-web` running, note `date` in Ubuntu and `Get-Date` in PowerShell, put the PC to
sleep for 5 minutes, wake it, then check: `docker ps` works, the `curl.exe` line above still answers, and the two clocks (is Ubuntu's
`date` close to Windows' time, or minutes behind?).

**7. Can Windows resolve a `.doze` name served from WSL?** In Ubuntu: `sudo python3 ~/e0/windows/dnsstub.py` (leave it running). In PowerShell
**as administrator**:
```
Add-DnsClientNrptRule -Namespace ".doze" -NameServers "127.0.0.1"
Resolve-DnsName api.orders.doze         # expect 127.0.0.1; write down the result or the error
```
If it fails, also try after `wsl --shutdown` and a restart of the stub, and note whether Windows Defender or a firewall asked anything.

**8. Windows-only checks (write the answers down).**
- Is Docker Desktop installed, or was it? Is there a `docker.exe` on Windows? `Get-ChildItem \\.\pipe\ | Where-Object Name -like "docker*"`
- Which edition is it (Home or Pro, from step 1)? Did `wsl --install` need a reboot? Did anything ask for an administrator password again?
- Optional: in `%USERPROFILE%\.wslconfig` try `[wsl2]` then `networkingMode=mirrored`, run `wsl --shutdown`, and repeat the `curl.exe` test in 6e.
  Write down what changed, then remove the file again.

**9. Clean up and send the results.**
```
# in Ubuntu
docker rm -f $(docker ps -aq --filter label=dev.doze.xp=1) 2>/dev/null
# in PowerShell as administrator
Get-DnsClientNrptRule | Where-Object Namespace -eq ".doze" | Remove-DnsClientNrptRule -Force
wsl --unregister Ubuntu-24.04              # only when you are completely done: it deletes the distribution
```
Stop the memory sampler (Ctrl-C). Zip `C:\e0\results`, `C:\e0\logs` and your written-down answers (any text file) and send them to the owner.
In the zip there should be: `machine-<name>.json`, `machine-<name>.txt`, `vmmem-<name>.csv`, one JSON per script, and your notes.

## What the owner does with it

Writes the numbers into `docs/port/containers/EXPERIMENTS.md` and PLAN 4.3 in place of "not yet measured", and decides the Windows substrate
(SPIKES.md, Q4). Nothing in this folder is a verdict on your machine.
