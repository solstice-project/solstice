# solstice

A simulator of IBM's midrange machines, from the System/38 to the PowerPC AS/400, each running
IBM's own code from IBM's own media: the processor, main store, the bus or channel with its I/O
processors, disk units, tape and optical drives, twinax workstation controllers with their displays
and printers, a LAN port, and the service processor.  Three families of machine, from CPF R8 (1987)
to OS/400 V5R2 (2002), the last release the 9401-150 runs:

| family | processor | models | releases |
|---|---|---|---|
| [System/38](#a-system38-machine) | IMPI, behind the System/38's channel | the 5381 (`--model S38`) | CPF R8M0: SM1 and the vertical microcode from the Service Library diskettes, CPF from its distribution tape |
| [CISC AS/400](#a-cisc-machine) | IMPI | 9402 A02, D02, F02 and F04; 9404 B10 and 200 | from tape: OS/400 V1R1 (B10), V2R1 (B10, D02), V2R2's licensed internal code (A02), V2R3 (B10, D02, F04), V3R2 (A02, B10, F02, 200) |
| [RISC AS/400](#install-os400-three-ipls) | PowerPC AS, tags active | the 9401-150 (the default); other models' VPD over its system unit, a 9402-400 for V3R6 | from disc: V3R6, V4R1 (the Advanced/36 release, with SSP), V4R3, V4R4, V4R5 and V5R1; V5R2's licensed internal code |

Each release installs onto blank disks and IPLs the installed system, by one procedure with no
data of its own in the machine; the consoles are served to any TN5250 client.  How far each
release is measured: the RISC releases in [running.md](docs/running.md#the-releases) and
[architecture.md](docs/architecture.md#releases), the CISC models in [impi.md](docs/impi.md), the
System/38 in [s38.md](docs/s38.md).  V4R3, V4R1 and V3R6 run under the experimental hardware
environment only; V5R2's OS/400 install stops at the disk configuration report.

This repository is the machine: one program, `solstice`, built from the crates in `crates/`.
It carries no IBM code and no part of IBM's media: you supply the install discs, tapes and diskettes.

## What you need

* **The install media of the release you run.**  For the RISC machine, the install discs of one
  release (V4R4, V4R5 or V5R1 for this walk-through), as ISO images: `I_BASE_01`
  (the licensed internal code) and the `B2924_0x` set (OS/400, language feature
  2924).  No release is declared: the machine takes what it needs from the disc.  A disc may be
  given as `.iso`, `.iso.bz2` or `.iso.gz`, by path or by URL; nothing needs unpacking or downloading.
  Additional discs (other than the load source) may also be `.udf`, `.udf.bz2`, or `.udf.gz`.
* **A current stable Rust toolchain** to build the program, and a C compiler for the TLS that
  Meridian uses to reach a `wss://` snusnu concentrator (rustls with ring, the only crates from
  outside this repository; `--no-default-features` builds without them). On macOS, install Xcode Command Line Tools as well: the vmnet bridge is compiled
  with `clang`.
* **A TN5250 client** to use the console.

## Download

Ready-to-run programs for Linux, macOS and Windows, built from the newest code, are on the
[latest build](https://github.com/solstice-project/solstice/releases/tag/latest) page.
[Automated builds](docs/automated-builds.md) tells you which one to choose.

## Build

```sh
(cd crates && cargo build --release -p solstice)        # crates/target/release/solstice
# (cd crates && cargo build --release -p solstice --no-default-features)   # no TLS, no crate from outside
export PATH="$PWD/crates/target/release:$PATH"          # or copy it where you keep programs
```

A profile-guided build, trained on a licensed internal code disc, runs the interpreter about 30%
faster ([a profile-guided build](docs/running.md#a-profile-guided-build)).

The hosts it builds for: Linux (x86-64, AArch64, ppc64le), macOS, Windows (x86-64), and AIX --
IBM i's PASE too, with IBM's Rust for AIX.  On IBM i, put IBM's Rust SDK on the path
(`/opt/freeware/lib/RustSDK/1.96/bin`) with `RUSTC_STAGE=1` set, and give the linker the
directory that holds `libunwind` (in `~/.cargo/config.toml`: `[target.powerpc64-ibm-aix]
rustflags = ["-L", "native=/QOpenSys/QIBM/ProdData/TextSearch/server1/libc"]`).  On AIX and
PASE, build the release without link-time optimisation (`CARGO_PROFILE_RELEASE_LTO=off cargo
build --release -p solstice`: the XCOFF linker refuses it), and know that IBM i's root file system keeps no holes, so a disk image
there takes its full size.  What a host lacks -- a network on AIX and PASE, TAP-Windows6 on a
Windows that has not installed it ([the LAN port on Windows](docs/windows-networking.md)) -- the
machine runs without, and says so when it boots ([The host](docs/architecture.md#the-host)).
The panel's window is Linux's, Windows' and macOS's, where GTK 4 is installed (on macOS,
Homebrew's: `brew install gtk4`); on AIX and IBM i the panel is drawn in the terminal and no
window toolkit is used ([the front panel](docs/running.md#the-front-panel)).

## Install OS/400: three IPLs

A machine is a directory.  Make one:

```sh
solstice init mymachine        # the machine: its declaration, a blank disk, a console, a printer
```

Then plug it in, with the first disc in the optical drive:

```sh
solstice pluginpanel mymachine --cdrom I_BASE_01.iso
```

The machine stands by: the service processor, the drives and the console's listener are up, the
processor has no power, and the terminal is the machine's front panel.  The panel shows the
keylock and the IPL type, as large as the reference code; a new machine stands at keylock
Manual and IPL type D, which is what the first phase wants.  At the panel, `k` turns the keylock
to its other position, `i` moves the IPL type to the next (A, B, C, D), `p` is the power button
(on from standby; off asks first), `l` loads a disc and `q` quits.  The operator log -- the
reference codes, the console's panels and the stop -- goes into the session's `operator.log`
([The machine directory](#the-machine-directory)).

Launch your favourite TN5250 client and connect it to `localhost:2323`, the console's port, to
answer the system's panels.  The client's terminal type must match the display station the
machine declares: `IBM-3179-2` for the console `init` declares.  A client that announces another
type is refused, with a panel naming the one to use.  The client stays connected from phase to phase; between IPLs it
shows "System not available".

**Phase 1: install the licensed internal code** onto the blank disk.  With keylock Manual and IPL
type D on the panel, press `p`: a D IPL from the disc, then the usual procedure for a licensed
internal code install.  When the install ends, the system IPLs again by itself, in the same run,
and comes back to the menu the install was started from.

**Phase 2: install OS/400** from that menu, with the licensed internal code disc still in the
drive (the IPL after the install reads from it once), by the usual procedure for an OS/400
install.  Load each disc when the system asks for it, at the panel with `l`, or from a second
terminal:

```sh
solstice media mymachine load B2924_01.iso
```

When the install is done, sign on and power the system down (`PWRDWNSYS`): the machine returns
to standby, its panel still in the terminal.

**Phase 3: IPL the installed system**, and every IPL after it: at the panel, `i` to IPL type A,
`k` to keylock Normal for an unattended IPL to Sign On (or leave it at Manual for an attended
one), and `p`.  Each power-down returns the machine to standby; `q` in standby stops the machine
and leaves the panel, and while the processor has power `q` asks first.

**The same with `boot`.**  `solstice boot` is the headless form: each command starts the one IPL
its command line names, the IPL type and the keylock, as soon as power is applied, shows the
operator log in its terminal in place of the panel, and ends the run when the system powers off.
One command a phase, and Ctrl-C to stop the machine cleanly when phase 1 is back at its menu:

```sh
solstice boot mymachine --ipl D --keyswitch M --cdrom I_BASE_01.iso   # phase 1
solstice boot mymachine --ipl A --keyswitch M --cdrom I_BASE_01.iso   # phase 2
solstice boot mymachine --ipl A --keyswitch N                         # phase 3, or --keyswitch M
```

`solstice info mymachine` reads what the disk holds between IPLs, `solstice panel mymachine` shows
a running machine's front panel in another terminal, `solstice config mymachine ...` changes the
machine while it is not running (`--station 1.0=3477-FC:2324` adds a display), and
[running.md](docs/running.md#a-machine-and-its-install-in-three-ipls) has the commands in detail.

## A CISC machine

`--model` chooses the machine: a RISC model (`150`, the default, and the others
[configuration.md](docs/configuration.md) lists) makes the PowerPC AS machine above; `A02`
makes the CISC machine, a 9402 A02 with one disk unit, a tape unit and a console.  It installs
OS/400 V3R2 from tape, so you supply the V3R2 master tape as a SIMH `.tap` image: one volume
holding the licensed internal code, the operating system and the licensed programs
(`V3R2-2924/os400_v3r2master.tap` in the QA media).

```sh
solstice init a02 --model A02 --main-store 64          # a blank 6607 disk unit; main store 8 to 2040 MB (32 by default)
solstice boot a02 --ipl D --keyswitch M --tape os400_v3r2master.tap
solstice panel a02 cpfunction 24                       # at A600 6001: install the licensed internal code
solstice boot a02 --ipl A --keyswitch N                # the installed system, to Sign On
```

The type D IPL installs the licensed internal code onto the blank disk; when it ends, the system
IPLs from the disk by itself in the same run, and the operating system installs from the
master tape, still in the unit, by the usual procedure.  The console is a 3179-2 on port 2323, as on the RISC machine, unless
`--station 0.0=TYPE-MODEL:PORT` says otherwise.

Two cards are optional. `--ethernet TAP` adds a 2617 LAN IOP at card position 3
([impi.md](docs/impi.md#the-2617-lan-iop)). `--station C.P.A:PORT` adds a 2661 twinax
workstation controller at card position C, with a display at cable port P, address A
([impi.md](docs/impi.md#the-twinax-workstation-controller)).

The two workstation controllers work differently. The built-in workstation function, part of
the multi-function I/O processor, is emulated at the 5250 data stream: the emulator answers what
the system sends, and each display is served to a TN5250 client. The 2661 runs the controller's
own code, which the system loads into it at the IPL, on an emulated 80286. That code drives each
display over the twinax cable, so the emulator models only the display at the cable's end, drawn
on a plain terminal (`telnet 127.0.0.1 PORT`). The built-in function is the default and the
console. At card position 2 the 2661 takes its place and the 2661's first display is the
console; at 3 to 15 the 2661 sits beside it. With a LAN, card 3 is the 2617's, so the 2661 goes
in 4 to 15:

```sh
solstice init a02 --model A02 --ethernet sol0 --station 4.0.0:5270 --station 4.0.1=3179-2:5271
```

A CISC machine performs IPL types A, B and D, and `plugin`, `pluginpanel`, `panel`, `media` and
`snapshot` work on it as on the RISC machine.  Its debugger is a command line over TCP,
`[debug] console_listen` ([debugger.md](docs/debugger.md#the-cisc-machines-debugger)).
[impi.md](docs/impi.md) describes the machine part by part.

## A System/38 machine

`--model S38` makes an IBM System/38: the IMPI processor run as the System/38's, behind its
channel, with its diskette magazine drive, two 62PC disk drives, a 3430 tape unit and the system
console.  It runs IBM's own System/38 code -- the service monitor SM1 and the vertical microcode
(VMC) from the Service Library diskettes, and CPF, the Control Program Facility, installed from
its distribution tape ([s38.md](docs/s38.md)).

You need the twenty diskettes of the **IBM System/38 5381 Service Library** (SLV1A to SLV1R,
SLV2A to SLV2K, as ImageDisk files) and the **CPF (5714-SS1) R8M0 distribution tape** as a SIMH
`.tap`.  Both are public, and `qa/media/s38-media.sh DIR` fetches all 21 into `DIR` (about 58 MB,
with `curl`), the diskettes as the two magazines, `DIR/M1` (SLV1A to SLV1R) and `DIR/M2` (SLV2A
to SLV2K).

To install CPF, an **AIPL floppy** is also needed: the installation diskette the alternate IPL
starts from.  No archived image of that floppy is available.  However, it is possible to
fabricate one from the contents of the CPF tape, which carries the programs the floppy holds.
To break this chicken-and-egg problem, `solstice media mk-s38-aipl-floppy TAPE.tap|TAPE.aws OUT.imd`
makes the floppy image you need to install CPF, from the tape.  You can later make the official
floppy image by running the SAVSYS command from within CPF.

Make the machine, put the magazines into its diskette magazine drive (magazine 1 in positions
1-10, magazine 2 in 11-20), and make the AIPL floppy:

```sh
qa/media/s38-media.sh s38-media
solstice init s38 --model S38          # 8 MB of main store, the console on port 2323, a 3430, two new 62PCs,
                                       # a WSCE at OU 30 with four 3179-2s at 30-00..30-03 on ports 2324..2327
solstice media s38 --diskette load M1 s38-media/M1
solstice media s38 --diskette load M2 s38-media/M2
solstice media mk-s38-aipl-floppy s38-media/5714-SS1_R8M0_Control_Pgm_Facility_3-26-87.tap s38-aipl.imd
solstice info s38                      # M1 1 SLV1A ... 10 SLV1R, M2 11 SLV2A ... 20 SLV2K
```

Then apply power.  The machine stands by, and the terminal is its operator/service panel:

```sh
solstice pluginpanel s38
```

The panel draws the System/38's lights and its switches as they stand (`LEFT 0 Normal  RIGHT 0
Normal  MAINTENANCE MODE OFF  POWER OFF`), and its keys are the controls:

| key | the control |
|---|---|
| `[` `]` | the left rotary switch, a position back or on |
| `{` `}` | the right rotary switch, a position back or on |
| `m` | the maintenance mode switch, on or off |
| `p` | Power On: the IMPL the switches select (while the system runs, power off, asked first) |
| `l` | Load: the left switch's function (an IMPL and Eject Diskette ask first: the processor stops where it stands) |
| `d` | the diskette drive: the arrows choose a place (a magazine, one of its slots, an I/O slot), `e` empties it, Enter opens a list of the `.imd` files to load, with a path line to type in (Tab completes) and an entry that makes a blank diskette, Esc closes |
| `t` | a reel mounted on the 3430: its path, Enter |
| `q` | quit: the machine stops |

The same controls answer from a second terminal too, `solstice panel s38 switches 20M`, `power
on` and `load` ([The operator/service panel](docs/s38.md#the-operatorservice-panel)).

The console is a 3179-2: connect a TN5250 client announcing `IBM-3179-2` to `localhost:2323`.
At each menu, type the option's number and press Enter; F2 is the menus' CF2.

**Step 1: SM1, the service functions.**  The alternate IMPL with the maintenance mode switch
on starts SM1 from SLV1A with its service menus.  At the panel, `]` twice (LEFT reads `2 Alt
IMPL`), `m` (MAINTENANCE MODE ON), and `p`: Power On.

SM1's PRIMARY MENU comes.  Four service functions make the system's disks, in the order below.
Start each with 2 (Start a service function) at that menu, then the function's number at the
START A SERVICE FUNCTION MENU.  When it is done, press Load, `l` and `y`: the IMPL starts again
with the switches as they stand, and SM1's PRIMARY MENU comes back for the next function (its
completion displays do not lead back to it themselves).  The diskettes the system writes keep
what it wrote, MCR Update's machine configuration record on SLV1B among them: the load wrote
each one into the machine as a raw image, which takes the system's writes.

1. **8, Aux Storage Init: drive 1.**  Enter at the display warning that the program destroys all
   data, and at DASD CONFIGURATION ON 62PC-1 CAN NOT BE READ (the drive is new).  At the
   AUXILIARY STORAGE INITIALIZATION PRIMARY MENU, 7 (62PC-1 Options), then 1 (Initialize 62PC-1
   and Reset DASD Configuration), and Enter.  AUXILIARY STORAGE INITIALIZATION COMPLETE.  Load.
2. **3, MCR Update: declare drive 2.**  At its PRIMARY MENU, 2 (Update MCR on SLV1B); at the
   SLV1B TEMPORARY COPY MENU, 1 (the MCR from SLV1B in position M1); at the MCR UPDATE MENU, 11
   (62PC); at the 62PC MENU, 2 (62PC 2, OU 51), and Enter at its UNIT SPECIFIC DATA PROMPT to add
   the defaults shown.  At OU ADDED TO MCR, F2 three times, back to the display saying the MCR
   has been updated in main storage only, and 1 to copy it to SLV1B: REPLACE TO SLV1B WAS
   SUCCESSFUL.  Load.
3. **8, Aux Storage Init: add drive 2.**  Enter at the warning.  At its PRIMARY MENU, 2 (Add New
   DASD), then 3 (Add Selected DASD to the System ASP); type 51, the second drive's OU, and Enter
   (it is marked `*A 51`), F2 to end the selection and F2 again.  6 (Perform Pending
   Initializations), Enter, and Enter at PERFORM PENDING INITIALIZATIONS.  AUXILIARY STORAGE
   INITIALIZATION COMPLETE.  Load.
4. **4, Link Load: the VMC onto the drives.**  At LINK/LOAD's PRIMARY MENU, 3 (Load All
   Microcode from SLV), and Enter at the CAUTION that all existing microcode is deleted.  When
   the menu comes back, 1 (Complete Link/Load Processing): SM1's PRIMARY MENU returns with "A
   TASK ENDED WITH A RETURN CODE OF 0000".

**Step 2: install CPF.**  The IMPL from the disk with the alternate IPL from the AIPL floppy in
slot M1.1, the CPF tape on the 3430.  At the panel:

1. `d`, Left to `M1`, Enter, then `s38-aipl.imd` in the list and Enter: magazine 1 holds the AIPL floppy alone, in place of
   the first ten of the Service Library (the alternate IPL reads M1.1); magazine 2 stays
   as it is.
2. `t`, then `s38-media/5714-SS1_R8M0_Control_Pgm_Facility_3-26-87.tap` and Enter: the CPF reel on the 3430.
3. `]` three times (LEFT `5 IMPL`), `}` twice (RIGHT `2 AIPL`), `m` (MAINTENANCE MODE OFF).
4. `l` and `y`: Load.

At the console: Enter at CPA2202 (security information for all user profiles defaulted; G is
the reply already there), and at each MESSAGE QUEUE - QSYSOPR display.  At the INSTALL TYPE
PROMPT, the date and the time, two digits a field, then `*YES` (cold start), `*NORMAL`, and
`*YES` to restore the system values, the edit descriptions and the reply list from the medium,
and Enter.  Enter at the INSTALL PROMPT (restore I/O configuration from medium: `*NO`); the
installer then loads QSYS from the tape.  At "Enter password to sign on", the password
`SECOFR`, IBM's shipped default for the security officer; Enter at the START CONTROL PROGRAM
FACILITY PROMPT (the defaults) and at the system operator's messages, to the COMMAND ENTRY
DISPLAY.  CPF is installed.

**Step 3: every IPL after it.**  `p` and `y` at the panel remove the system's power where it
stands (no shutdown), and the machine stands by again; `q` stops it.  The next time,
`solstice pluginpanel s38` and `p`: with both switches at 0 Normal, as a new run's panel has
them, Power On is the IMPL and the normal IPL from the disk (as LEFT `5 IMPL`, RIGHT `0 Normal`
are).  The sign-on comes in seconds: `SECOFR`, then Enter at START CPF and the system
operator's messages to the COMMAND ENTRY DISPLAY.  A new run's 3430 is empty: `t` mounts the
reel when the system is to use it (`u` unloads it); without one, CPF says "Error on device
QTAPE5" as it starts, and goes on.  `d`, then `S1`
and a file from the list, puts a diskette in I/O slot 1 for CPF's `LOC(*S1)`; `solstice media s38 --diskette`
does the same from a second terminal, and on a stopped machine
([Changing diskettes](docs/s38.md#changing-diskettes)).

`solstice boot s38 --ipl 20M` (or `52`, `50`) is the other way to start: the switches named and
Power On pressed at once ([s38.md](docs/s38.md#the-ipl-the-rotary-switches)).

`qa/packs/s38-cpf.pack` runs all of it unattended ([testing.md](docs/testing.md)).

## The machine directory

Everything a machine is and keeps is in its directory; every command names it first
(`solstice boot mymachine ...`, `solstice media mymachine ...`).

| in `mymachine/` | what it holds |
|---|---|
| `chassis.toml` | the declaration `init` writes and every run reads; its first key, `format = 2`, is the machine format, and a program refuses a machine of a format not its own |
| `storage/` | what the hardware stores: the DASD images, the service processor's store, the snapshots |
| `printers/` | each job a printer printed, a folder per printer (`printers/3.0/`) |
| `sessions/` | one directory per run of the machine, a session: its operator log, trace and events, and while it runs `control.port`, where its control port listens.  `sessions/current` names the session in progress, else the last: a link on Linux, macOS and AIX, so `mymachine/sessions/current/operator.log` is always the current log, and on Windows a file holding the session's name ([the machine directory](docs/running.md)) |
| `cache/` | discs fetched and decompressed, kept from session to session |

[running.md](docs/running.md#the-machine-directory) lists every file.

## The default machine

`solstice init mymachine`, with no other argument, declares a reasonable default machine: one
that installs, with every peripheral a tour of it needs -- a console, a printer, the optical
drive and the tape unit.  `mymachine/chassis.toml` says what it is, and each part has a flag
that changes it:

| part | what `init` declares by default | to change it |
|---|---|---|
| system unit | model 150, processor feature 2270 | `--model`, `--feature` |
| firmware environment | the hardware environment, a real system unit's (experimental) | `--environment simulator` (for V5R1 and V5R2) |
| main store | 128 MB | `--main-store MB` |
| disk | one 6607-050 disk unit (4.19 GB), unit 1, the load source; its image is `storage/dasd0.qcow2`, blank | `--disk-unit N=TYPE` (unit 1 replaces it, another adds one), `--load-source N` |
| optical drive | one 6320-002, empty until `--cdrom`, the panel or `solstice media` loads a disc | |
| tape unit | one 6380-001 on a 63A0-001 controller, empty | `--remove-tape` leaves it out |
| console | one 3179-2 at twinax port 0, switch setting 0, on the 266C-001 workstation controller, served to a TN5250 client on port 2323 | `--station 0.0=TYPE-MODEL:PORT` replaces it; `--station P.S=TYPE-MODEL:PORT` adds a display |
| printer | one 3812-1 at twinax port 3, switch setting 0; its jobs go into `printers/3.0/` | `--remove-printer 3.0` leaves it out; `--printer 3.0=TYPE-MODEL` names its model; `--printer P.S` adds another |
| sockets | every listener on `127.0.0.1` only: the console's, and the control port the front panel and the commands use | `--listen A[,B...]`, `--control-port N` |
| LAN adapter | none on Linux and Windows; 2723-001 with shared NAT on macOS | `--ethernet TAP` on Linux and Windows (a TAP-Windows6 adapter: [the LAN port on Windows](docs/windows-networking.md)); on macOS, choose another `[lan] mode` or `none` ([configuration](docs/configuration.md#the-lan-port)) |
| identity | a serial number and system unique ID chosen at random, as a machine leaves the factory | `--serial`, `--unique-id`, `--factory-blank` |

The console is at port 0, address 0, where the system looks for it.  Every listener binds to
`127.0.0.1` unless `[listen] addresses` in the file says otherwise; neither a station's port nor
the control port asks for a password, so bind beyond it only on a network you trust
([The listen addresses](docs/configuration.md#the-listen-addresses)).  The same flags change a
machine later, while it is not running: `solstice config mymachine --remove-tape`.

The licensed internal code runs under the hardware environment, a real system unit's firmware
mode, which `init` declares; it is experimental.  V3R6, V4R1, V4R3, V4R4 and V4R5 install and IPL under it;
V5R1 and V5R2 are measured under the simulator environment, so make their machines with
`init --environment simulator`
([The firmware environment](docs/configuration.md#the-firmware-environment)).

## Choosing the disk

`init` gives the machine a 6607-050 disk unit unless it is told another model.  Some of the
models, and the space each gives the system:

```sh
solstice init mymachine --disk-unit 1=6606   # 1.97 GB
solstice init mymachine                      # 6607, 4.19 GB: the default
solstice init mymachine --disk-unit 1=6717   # 8.59 GB
solstice init mymachine --disk-unit 1=6718   # 17.55 GB, the largest
```

[configuration.md](docs/configuration.md#disk-unit-models) lists every model.  Whatever the
model, a new DASD image is a qcow2 file of its tables only: the host pays only for what the
system writes.

## Choosing main store

`init` gives the machine 128 MB of main store unless it is told another size.  The machine
presents main store as main-store cards of one size, so the size goes in steps: 64 MB steps up to
512 MB, 128 MB steps up to 1 GB and 256 MB steps up to 2 GB.

```sh
solstice init mymachine                     # 128 MB: two 64 MB cards, the default
solstice init mymachine --main-store 512    # eight 64 MB cards
solstice init mymachine --main-store 2048   # eight 256 MB cards, the largest
```

Any other size is refused, naming the nearest sizes accepted.  The host maps main store on
demand: it pays only for what the system touches.

## Where to read next

* [running.md](docs/running.md) -- the commands, the releases, the machine directory, the
  configuration banner, discs and tapes, the console client, printing, the network, the front
  panel, snapshots.
* [configuration.md](docs/configuration.md) -- the machine declaration: every table and key, the
  bus and the units the machine declares on it.
* [architecture.md](docs/architecture.md) -- the machine drawn as hardware, the crates, the bus,
  the image profile and the releases, observers.
* [generic-ipl.md](docs/generic-ipl.md) -- the one IPL procedure every release runs by, what
  stays declared, and what is measured.
* [console.md](docs/console.md) -- the 5250 display, its keys and the front panel.
* [impi.md](docs/impi.md) -- the CISC machine: the A02, the bus, the service
  processor, the MFIOP, the IML hand-over, running one.
* [s38.md](docs/s38.md) -- the System/38 machine: its media, its declaration, the IPL by the
  rotary switches, the console, the operator/service panel, changing diskettes while it runs.
* [debugger.md](docs/debugger.md) -- the debugger: GDB, LLDB and `solstice debug` attached to a
  running machine; breakpoints, steps, guarded writes, symbol manifests, checkpoints; the CISC
  machine's command line.
* [snippet.md](docs/snippet.md) -- the snippet harness (`solstice-cpu-ppcas`'s `snippet` example): a
  block of instructions run on the processor alone, checked against what it must produce.
* [control.md](docs/control.md) -- the control port: the protocol a front panel, a script or a
  manager of machines operates a running machine with.
* [references.md](docs/references.md) -- the architecture and device references the machine follows.
* [testing.md](docs/testing.md) -- `solstice-qa`: a release's whole install run unattended from a
  written procedure, and the nightly workflow that runs it.
* [automated-builds.md](docs/automated-builds.md) -- the programs built from `main`: the archives, when
  they are built and how they are published.
* [contributing.md](docs/contributing.md) -- how to build and test, and how a change is described.

## Acknowledgements

Thank you to [jgeorge44](https://github.com/jgeorge44), [PoC-dev](https://github.com/PoC-dev)
and [peclark1](https://github.com/peclark1) for their testing and QA, and to the IBM i hobbyists
Discord community for their help and support.

The changelog ([CHANGELOG.md](CHANGELOG.md)) names the authors of the code, pull request by pull
request.

## Licence

The code and the documentation are licensed under the MIT License (`LICENSE`).  See `NOTICE`.
