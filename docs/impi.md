# The IMPI machine

The IMPI machine is the CISC AS/400 as solstice runs it. The model to declare is a 9402 A02
running OS/400 V3R2; a 9404-200 (`--model 200`) also runs OS/400 V3R2
([The 9404-200](#the-9404-200)). The 9402 D02 and F04 run OS/400 V2
([The 9402 D02 and F04](#the-9402-d02-and-f04)).

| part | on the real CISC machine | bus unit | declared by | code |
|---|---|---|---|---|
| processor and main store | the system processor | - | `--main-store` | `solstice-cpu-impi` |
| bus | the system bus, bus 0 | - | nothing of its own | `solstice-machine-impi::CiscBus` |
| service processor | panel, battery clock, storage that survives a power-off | 0 | `--serial`, `[clock]` | `solstice-machine-impi::SpUnit` over `solstice-sp` |
| MFIOP | the 2642-001 card (the 200's 917B-001, the D02's 9146-001, the F04's 9143-001, the B10's 2507-001): disk, tape, twinax | 1 (the workstation function: 2) | `--disk-unit`, `--station`, `--printer` | `solstice-machine-impi::Mfiop` over `solstice-iop`, `solstice-devices` |
| 2617 LAN IOP (OS/400 V2: 2625) | a LAN IOP card, its Ethernet port | 3 | `[lan] type = "2617-001"` (`"2625-001"`) | `solstice-machine-impi::Mfiop`, `solstice-iop::acme` |
| twinax workstation controller (optional) | a 2661 card (a B10's is a 6140) running its own code, with twinax displays on its cable | 2, in the workstation function's place, or 3..15 beside it (4..15 with a 2617) | `[twinax_controller."C"]`, `[twinax_station."C.P.A"]` | `solstice-machine-impi::twinax_card` over `solstice-wsc`, `solstice-cpu-x86`, `solstice-devices` |
| IML hand-over | what the service processor loads before the first instruction | - | `boot --ipl D --tape`, `--ipl A`, `--ipl B` | `solstice-machine-impi::handover`, `solstice-environment`, `solstice-media` |

```mermaid
flowchart LR
    CPU[IMPI processor<br/>main store] --- BUS[bus 0]
    BUS --- SP[service processor<br/>bus unit 0]
    BUS --- MFIOP[MFIOP<br/>bus unit 1]
    BUS --- WSF[twinax workstation function<br/>the MFIOP's second bus unit]
    MFIOP --- DISK[disk units, one the load source]
    MFIOP --- TAPE[tape unit]
    WSF --- CONS[console display]
    WSF --- PRT[printers]
```

The machine has four parts. The IMPI processor executes the licensed internal code and the
programs compiled for it. The service processor controls the processor and owns the control
panel. The MFIOP holds the disk units, the tape unit and the twinax workstations. The bus joins
the three.

The machine fits the three layers of [architecture.md](architecture.md) as the PowerPC AS
machine does. The processor and the bus with its units are the machine. The IML hand-over is
the environment: what main store holds before the first instruction. The system is the same
`solstice-system` that runs the RISC machine. It provides the declaration, the session, the
console listeners, the front panel and the control port. `boot` takes a path of its own for the
CISC image ([The CISC machine](architecture.md#the-cisc-machine)).

This page describes the A02 first, then the D02 and the F04, then each component in bus order,
then what is known of the horizontal microcode the processor stands in for, then how to run the
machine. Each component section ends with what it does not do yet. A
closing appendix lists where the machine answers otherwise than the RISC machine.

## Glossary

| term | meaning |
|---|---|
| IMPI | The instruction set of the CISC AS/400: the System/38's instructions plus the AS/400's additions. The licensed internal code is written in it, and the programs a user compiles are translated into it. |
| licensed internal code | IBM's code beneath the operating system. On the CISC AS/400 it has two layers. The vertical layer (VLIC) is an IMPI program that lives on the load source. The horizontal layer (HLIC) is the microcode of the real processor, which solstice's processor stands in for. |
| IPL | Initial program load, the boot. Type A or B loads the licensed internal code from the load source. Type D loads it from tape. |
| service processor | The small computer inside the AS/400 that controls the big one. It owns the control panel and the battery clock. It is bus unit 0. |
| MFIOP | The multi-function I/O processor, the card that holds the disk units, the tape unit and the twinax workstation function. It is bus unit 1. |
| bus unit | A card the processor reaches over the system bus, by number. |
| load source | The disk unit the licensed internal code is installed on and IPLs from. |
| step | One IMPI instruction fetched and executed. The machine counts time in steps. When the processor has no task to run, the count jumps forward to the step the next bus event is due at. |

## The 9402 A02

The 9402 A02 is a small CISC AS/400 of the early 1990s. It is the machine to declare. It runs
OS/400 V3R2 from one multi-function I/O processor card. The V3R2 install tape's model table
lists it with processor feature 25A0.

| | |
|---|---|
| system unit | 9402 model A02, processor feature 25A0 |
| release | OS/400 V3R2, installed from tape |
| main store | 32 MB by default; 8 to 2040 MB with `--main-store` ([Main store](#main-store)) |
| I/O | one MFIOP card, type 2642-001: one disk unit, one tape unit, the twinax workstation function |
| disk unit | 6607-030 by default; the types the declaration takes are listed below |
| tape unit | 6335-001 |
| console | a twinax display at station 0.0, a 3179-2 by default, served on TCP port 2323 |

### Declaring one

`init --model A02` declares a 9402 A02 with one disk unit, one tape unit and a console. The
declaration and its rules are in configuration.md
([The CISC machine: a 9402 A02](configuration.md#the-cisc-machine-a-9402-a02)).

```sh
solstice init a02 --model A02 --main-store 16 --disk-unit 1=6607-030 \
    --station 0.0=3477-FC:2323 --printer 1.0=3812-1
```

| what | key or flag | meaning |
|---|---|---|
| main store | `--main-store 8`, `12` or `16` | Megabytes. The licensed internal code sizes its storage management by it. |
| the disk unit | `--disk-unit 1=TYPE-MODEL` | The load source. `6607-030` by default. More units are `[disk_unit.N]` tables ([Several disk units](configuration.md#several-disk-units)). |
| the console | `--station 0.0=TYPE-MODEL:PORT` | A twinax display at station 0.0. A 3179-2 on TCP port 2323 by default. `--remove-station 0.0` declares no console. |
| a printer | `--printer P.S=TYPE-MODEL` | A twinax printer at port `P` switch `S`. Use port 1 and up. |
| the serial | `--serial PP-SSSSSSS` | The system serial the service processor reports. |
| the clock | `[clock] source`, `rate`, `idle_jump_max`, `tod_start` | The time source and where the battery clock starts ([The schema](configuration.md#the-schema)). |
| the log | `[log] ring`, `[log] sp_trace` | How many last instructions the stop dump lists. Every service-processor message in the trace. |

The declaration takes the disk unit types `6607-030`, `6606-030` and `6602-030`, and the V2 units
`6103-030` and `6104-030`. The disk table of the V3R2 licensed internal code also names the
`6713-030`, but the licensed internal code install halts at B63D6160 on that unit as the load
source, and why is not yet understood, so the machine withholds it in every position (the load
source is the only one measured). `init` makes the DASD image blank at the unit's size: a qcow2
image of its tables only.

### What the emulator gives it

* the IMPI processor and main store
* the service processor, with its control panel and battery clock
* the MFIOP with the disk unit, the tape unit and the twinax workstation function for the
  console and the printers
* a blank load-source disk unit, which is enough. The install of the licensed internal code
  asks for no model-unique LIC tape on a model whose name begins with A, so the install
  formats the disk unit and needs only the install tape.

### Main store

`--main-store MB` (`[machine] main_store`) takes any whole number of megabytes from 8 to
2040 that main-storage cards can present; `init` declares 32 MB. The hand-over presents main
store to the licensed internal code as 1 to 8 cards of one size, the fewest that hold it:

| main store | cards | storage type (MCA+49) |
|---|---|---|
| 8 to 256 MB | of at most 32 MB each: 24 MB is one card, 64 MB two of 32 MB, 256 MB eight | 0 (`00`) |
| 257 to 2040 MB | of at most 256 MB each: 512 MB is two cards, 2040 MB eight of 255 MB | 1 (`10`) |

A size no such cards present is refused with the nearest sizes that are taken
(`37 MB: ... the nearest sizes are 36 or 38 MB`); a size above 2040 MB is refused with the
largest. 2040 MB is the largest size below 2 GB that 8 cards present; at 2 GB the system does
not IPL from disk.

The processor names a frame by a frame word, the frame's real address shifted right by a count
that grows with main store: the real address up to 16 MB, shifted by 1 up to 32 MB, by 7 up to
2 GB, so that every frame word fits the 24 bits of a page link. The hand-over sets the count
for the size declared and a snapshot carries it; the System/38's is always 0. The translator's
hash table grows with main store too ([The IML hand-over](#the-iml-hand-over)), so the chains it walks stay
short.

The V3R2 install and an IPL from disk have been run at 8 to 128 MB, 256, 300, 512, 1280, 1536,
1792 and 2040 MB. The 9404-200 enforces processor feature `#2030`'s hardware sizes (8, 16 or
24 MB, 16 MB by default). The D02 and F04 (OS/400 V2) keep the sizes below.

The B10 keeps its own sizes, any whole MB from 4 to 255 ([OS/400 V1](#os400-v1)), and is not
presented as cards: its main store is one entry of the main-storage VPD, storage type 0, as
every CISC machine's was before cards were modelled. V1R1 takes main store's extent from the VPD,
not its cards, and runs at sizes no cards present (255 MB). Its frame word, frame x 32, takes no
shift either: V1's forms, declared at the IPL, set the hand-over's count aside, so a B10 above
16 MB names its frames as it did before.

### What runs

The install from the V3R2 tapes on a blank disk unit runs. It installs the licensed internal
code, performs the IPL the system then asks for, and installs the operating system. The install
reaches the sign-on display at 8 MB of main store as at 16 MB. It runs attended at the console,
or unattended under `solstice-qa` (`qa/packs/v3r2-install-a02.pack`, [testing.md](testing.md)).
The licensed programs on the second tape install from the operating system's menus
(`qa/packs/v3r2-licpgm-a02.pack`).

* `PWRDWNSYS` shuts the system down.
* An IPL of type A of the installed disk unit reaches sign-on again, at the keylock's manual or
  normal position.
* The console serves long operator sessions through a TN5250 client.
* A twinax printer writes each spooled file as a text file.
* A snapshot of a running machine is read offline and resumed.
* Under `[clock] source = "instructions"`, two runs from fresh copies of one disk unit agree
  instruction for instruction.

### What it lacks

* An optical drive. The declaration takes disk units, one tape unit, the twinax workstations
  and a 2617 LAN IOP ([The 2617 LAN IOP](#the-2617-lan-iop)), and no other drives or cards.

What each component does not do yet is listed in its section below.

## The 9404-200

The 9404-200 (`init --model 200`) is a 9404 CISC AS/400 running OS/400 V3R2. Its service
processor reports machine type `9404` and 4-character model `" 200"`; the IML hand-over looks up
its VLIC model-table (`818002F0`) and extended model-feature (`818002F1`) records under
pseudomodel `00B` with processor feature `2030` and control-store load `84800030`.

| | |
|---|---|
| system unit | 9404 model 200, processor feature 2030 (pseudomodel `00B`, CS load `84800030`) |
| release | OS/400 V3R2 |
| main store | 16 MB by default; 8, 16 or 24 MB with `--main-store` (8 MB base plus optional 8 MB `#3117` or 16 MB `#3118`) |
| I/O | one MFIOP card, type `917B-001`: disk units, tape unit at bus position `07`, twinax workstation function (`2661-001` stand-in) |
| disk unit | `6606-030` load source by default; multi-disk configurations accept `6602-030`, `6606-030` and `6607-030` (position `7` is reserved for the tape unit and refused) |
| tape unit | `6378-001` at MFIOP bus position `07` (key `07000000`), reporting `*QIC525` |
| console | a twinax display at station `0.0`, a `3179-2` by default, served on TCP port 2323 |

```sh
solstice init m200 --model 200
```

Because the `917B-001` MFIOP places its internal `6378-001` tape drive at bus position `07`
(after the disk unit positions), declaring `[disk_unit.7]` on model `200` is refused to prevent a
bus-key collision (`07000000`). `[mfiop] code = "own"` remains B10-only and is refused on model
`200`.

The 200 installs only through the system-password bypass (`qa/packs/v3r2-install-200.pack`): a
system installed that way runs on the bypass's grace period and eventually reaches the end of it
([configuration.md](configuration.md)).

## The 9402 D02 and F04

The 9402 D02 and F04 are CISC AS/400s of OS/400 V2. The D02 is the 9402 of V2R1, and V2R3 runs
on it too; the F04 is declared from a V2R3 system's own records, and V2R3 runs on it as well. Each
has its own MFIOP card, disk unit and tape unit; the D02's twinax workstation function is a 2638.
The bus, the service processor and the processor are the A02's.

| | D02 | F04 |
|---|---|---|
| release | OS/400 V2R1 and V2R3 | OS/400 V2R3 |
| main store | 4, 8, 12 or 16 MB | 8, 12 or 16 MB |
| MFIOP card | 9146-001 | 9143-001 |
| disk unit | 6103-030, one or more (V2R3: a 6104-030) | 6104-030 |
| tape unit | 6341-001 (V2R3: a 6343-001) | 6343-001, writing *QIC1000 cartridges |
| workstation function | 2638-001 | 2661-001 |
| processor feature | the F02's, 2584 (their own is not modelled) | 2584 (default), or 2534 (experimental) |

### Declaring one

`init --model D02` and `init --model F04` declare the model with one blank disk unit of its type,
its tape unit and a console, as `--model A02` does. An installed system runs from its own disk
units: declare the model, then point each `[disk_unit.N]` at the system's image
([Several disk units](configuration.md#several-disk-units)).

```sh
solstice init d02 --model D02 --main-store 16 --station 0.0=3477-FC:2323
```

```toml
[disk_unit.1]
type = "6103-030"
image = "storage/dasd0.img"    # the installed load source, raw 520-byte sectors
load_source = true

[disk_unit.2]
type = "6103-030"
image = "storage/dasd1.img"
```

The tape unit is a feature of the CISC MFIOP, not of its model: `[tape] type` takes the `6335-001`,
`6341-001`, `6343-001` or `6378-001` on any model. A cartridge saved on a 6343 restores onto a
machine that holds a 6343, so a D02 installing from a V2R3 tape written on a 6343 declares `[tape]
type = "6343-001"`, and its load source the 6104-030 the system that wrote it had:

```sh
solstice init d02 --model D02 --main-store 16 --disk-unit 1=6104-030
```

```toml
[tape]
type = "6343-001"
```

### What the emulator gives it

* the A02's processor, bus and service processor
* the model's MFIOP, which holds every declared disk unit at its position and the tape unit
* the workstation function of the model's type, for the console and the printers
* for a V2R1 or V2R2 load source, the forms its licensed internal code needs from the processor,
  declared before the first instruction ([OS/400 V2](#os400-v2))

### What runs

* **V2R1 on a D02.** A blank D02 installs from a V2R1 distribution tape: the licensed internal
  code with function 24, then the operating system, to the sign-on and the Main Menu
  (`qa/packs/v2r1-install-d02.pack`). The installed system writes a distribution tape on the 6341
  with GO LICPGM option 40, "Create a distribution tape" (`qa/packs/v2r1-distribution-tape.pack`),
  and a blank D02 installs from that tape. The licensed programs of a distribution tape restore
  onto it.
* **V2R2 on an A02.** The licensed internal code installs from V2R2's tapes onto a blank disk
  unit.
* **V2R3 on a D02.** An installed V2R3 system, declared as a D02 with its 6104-030 load source and
  a 6343, IPLs to sign-on and writes a distribution tape on the 6343 with GO LICPGM option 40,
  its licensed programs with it (`qa/packs/v2r3-distribution-tape.pack`). A blank D02 with a
  6104-030 and a 6343 installs from that tape to the Main Menu (`qa/packs/v2r3-install-d02.pack`).
  Declared as an F04, the same system IPLs to sign-on as well.

You bring the media: the installed disk images, the install tapes or the cartridges. The packs
name them under `--media` and `--from` ([testing.md](testing.md#the-packs-are-here-the-media-are-not)).

#### OS/400 V2

The releases differ in a few forms that the processor cannot find out for itself, and in a few
that the machine must answer as the release expects.

| form | V2R1 | V2R2 | V2R3 | V3 |
|---|---|---|---|---|
| the hold count | the halfword at TDE+96 | the halfword at TDE+96 | the word at TDE+B8 | V3's record |
| the hold-record area's header | 0x40 bytes | 0x40 bytes | 0x100 bytes | offset 0 only |
| FNC2's FRAT entries (SC21-9037-03 p.10-222/223) | 10 bytes | 10 bytes | 8 bytes | 8 bytes |

* **The release.** The machine reads the load source's licensed internal code level, the
  halfword at +0x1CE of its DASD unit descriptor (sector 0x20): 0443 is V2R1, 0665 V2R2, 0766
  V2R3, 0A69 V3R2. For V2R1 and V2R2 it declares the hold layout and the 10-byte FRAT entries
  before the first instruction. The first IPL of a fresh install reads level 0, because that IPL
  writes the descriptor later; the year the nucleus modules were built decides then (91 V2R1,
  92 V2R2). V2R3's layout and V3's are told apart at the first hold, as before.
* **CREs.** V2R1 and V2R2 build their CREs in the handler of the monitored-CRE exception, which
  an SVL presents when it receives a monitored CRE (SC21-9037-03 p.6-5, 6-10); V3 has a task of
  its own for it. An exception SVL that finds no CRE waits on the ACQ until one is returned, as
  an SVL instruction does.
* **The nucleus.** V2R1's load source holds the nucleus as one load where V3's splits it in two;
  the IML hand-over takes either.
* **The workstation function.** V2R1 classes an IOP by its type from a table that has the 2638 and
  not the 2661. With a 2661 it never asks the IOP for its resource table and finds no console, so
  the D02's workstation function is a 2638.
* **The tape.** V2R1's save sends the blocks of a compressed object with write modifier 0x40,
  compression in the IOP, and its restore reads them back with read modifier 0x40. The IOP
  compresses and expands them (SNA string control). The 6343 reports *QIC1000 in its tape
  parameters and its vital product data; V2R3 initializes no cartridge in a unit that reports
  another density.
* **Trace hooks.** V2R2's routine entry and exit hooks, `EE 02` classes 7FFF and FFFF, pass as
  no-ops.
* **The LAN IOP.** V2R1's table of IOP types has no 2617; its Ethernet IOP is the 2625
  (`[lan] type = "2625-001"`), the same port with records of its own ([The 2625, OS/400 V2's
  LAN IOP](#the-2625-os400-v2s-lan-iop)).

**The load source's image.** A V2 system needs its load-source disk unit as a DASD image of
520-byte sectors: 8 header bytes and 512 data bytes each, in sector order, as a raw file or a
qcow2 image. A raw image is the unit's sector count times 520 bytes: 406,952,000 bytes for a
6103-030 (0xBF108 sectors), 1,004,257,800 for a 6104-030 (0x1D7801). A system of several units
needs each unit as its own image, each a `[disk_unit.N]` at the unit's position, the load source
the one with `load_source = true`. The licensed internal code and its unit descriptor on the
load source are what an IPL of type A or B reads.

#### OS/400 V1

OS/400 V1R1 installs and IPLs on a B10 (below); what the B10 and the other B models were is in
[cisc-b-models.md](cisc-b-models.md). The machine knows its licensed internal code by
the year the nucleus modules were built (88 for V1R1; 87 and 89 are taken as V1 too) and declares
V1's forms to the processor before the first instruction, at every IPL.

| form | V1 | V2 and V3 |
|---|---|---|
| a frame word: the hash chains, the page directory's links, the operands of LPDEA, LPDEAR, EPDE, IPDE, RPDE, RRCRR, NPDESI and OPDESI, HWA's result | the offset of the frame's entry in the primary directory (frame x 32) | the frame's real address (frame x 512) |
| HWA's I/O form, word 1 the byte's real address | immediate bit 0x80, whatever the other bits (V1R1 issues HWA 80, A0, C0 and E0; 81 is the I/O form there too) | bits 0x80 and 0x01 (HWA 81, A1, C1, E1) |
| EPDE of a V=R entry with its valid bit set | the entry takes the free form, its status cleared, and leaves its hash chain if it is on one, CC 1 | the entry is left, CC 1 |
| HWA's word 2, the byte's real address for an I/O descriptor | immediate bits 0x32 (HWA 32) | immediate bit 0x01 (HWA 33) |
| the synchronous bus operation (0D r,8) | enables task dispatching, as ETD does, the dispatcher's look at the ready tasks included | leaves task dispatching as it is |
| the hold tables | the System/38's: the hold hash table and the available record in the CAT (+8A, +92), a two-byte hold request block | B(D) and B(E), a request block of two halfwords |
| CAT+4A, the current TDE | the address the TDE was enqueued by (virtual for a process's) | the V=R form |
| TI's code in the machine check log | at +22 | at +44 |
| a message to a bus unit | bus commands 02, 42 and 82 | bus commands 02 and 42 |
| an IPCF request message longer than the rest of its page | contiguous in real storage, read whole | continued through its descriptors |
| the workstation function's bus unit | its card position's, 2, with no address written | the address the system writes to the card |
| a display station's VPD record | starts with the station's resource key and carries its keyboard identification at +20 | the generic record |

**Main store.** The B10 takes any whole number of MB from 4 to 255 (`--main-store`); a real
B10 had at most 16 MB. 255 MB is the most V1R1 runs at, and 256 is refused. Main store is presented as one
entry of the main-storage VPD whatever its size, and V1's frame words take none of the shift
the V2 and V3 machines' take above 16 MB ([Main store](#main-store)).

At 256 MB and above it does not. V1R1's storage management (#SMASIT, run by task SMAP01 at the
IPL) chooses how many page-out tasks (SMPOnn) and asynchronous-I/O tasks (SMAInn) to create
from a table of main-store sizes in 512-byte pages, taking the first row whose size is greater
than main store's:

| main store below | page-out tasks | asynchronous-I/O tasks |
|---|---|---|
| 0x1000 pages, 2 MB | 2 | 2 |
| 0x2000 pages, 4 MB | 2 | 2 |
| 0x4000 pages, 8 MB | 3 | 3 |
| 0x8000 pages, 16 MB | 4 | 4 |
| 0x10000 pages, 32 MB | 5 | 5 |
| 0x80000 pages, 256 MB | 6 | 6 |

At 256 MB or more no row is taken and it creates none of either. The IPL completes and Sign On
is shown; the first job that needs a free frame then waits forever in #SVE8PPR (+277A, +278A),
signalling a page-out task that does not exist, every other task idle. With the last row's size
raised to 512 MB in main store before the first instruction, 256 MB creates its six and six,
and a `DSPOBJD QSYS/*ALL` to a spooled file that hangs it otherwise completes. The table's end
is also as far as V1's frame word, the first form above, reaches: a three-byte integer holding
frame x 32 names frames below 2^24 / 32 = 2^19, of 512 bytes, 2^28 bytes or 256 MB. So no table
row would take V1R1 past 256 MB.

The declaration takes whole MB, and that keeps the bad page table where V1R1 can read it. The
hand-over places the table right after the primary directory (MCA+02), and the directory is main
store / 16 bytes, so the table starts on a 64 KB boundary exactly when main store is a whole
number of MB. #SMMSHST reads the table as a bitmap, one bit a frame (set: the frame stays out of
the storage pools), at MCA+02 plus an offset it adds to the address's low 16 bits only, so an
offset past a 64 KB boundary wraps back into the same 64 KB. With the hand-over's 64 KB blocks
(a size no real B10 had, and the declaration does not take) the table starts off a boundary:
at 255 MB and 64 KB the bitmap reads wrap into the primary directory's last 64 KB, its entries
are taken as bad-page bits, and 3,113 frames scattered through the top 15 MB stay out of the
pools, the same frames of each 128 KB (one 32-byte entry, 256 frames). At 256 MB less 64 KB the
pools hold only 232,577 KB. Describing the storage as two cards changes nothing; with the table
moved up to the next 64 KB boundary no frame is lost, and at 256 MB less 64 KB the pools hold
all 262,080 KB and the `DSPOBJD` completes.

A large main store also wants a larger load source: at 255 MB the operating system's restore
ran out of room on a 400 MB unit, and V1R1 installed to the Main Menu on a 6104-030
(`--disk-unit 1=6104-030`). About 1 MB of disk goes per MB of main store: OS/400 Release 1
keeps disk space equal to main store for its main-storage dump (announcement letter
ENUS288-287; the licensed internal code's own size includes the dump space for 4 MB only).

V1 opens its load-source disk at run time with the selector 0008/0008; the MFIOP routes it to
the disk, or to the tape when the open's unit address is the tape's, as it routes V2's and
V3's 0008/0000.

`init --model B10` declares a machine for OS/400 V1R1: the load-source IOP card type 2507 that
V1R1's bus manager tests the IPL parameters for, processor feature 2508 (the feature in the name
of the B10's model-unique LIC tape file), the model also in the processor's VPD entry, where
V1R1 reads it, and the control-store load id of that tape. The model table is V1R1's own IML
load (8070011E), and V1's FRAT entries are 10 bytes apart. The workstation function is a
6140, the B10's own twinax workstation IOP and one of the three workstation IOP types V1R1 knows
(6040, 6140, 6141). Its disk unit is the B10's own 315 MB unit, the 6100-015 (0x967C8 sectors);
the tape unit is the D02's, and the machine type stays 9402. Its console is declared as a display V1R1 knows
(`--station 0.0=3196-A1:PORT`; it has no 3477). On V1 a read of BCU register A answers "no card"
for the unit, which V1's bus manager passes over; the card IDs a B10's units reported are not
known either.

V1R1 knows five disk units (9332-200, 9332-400, 9335-B01, 6100-015, 0671-015) and installs
from five tape units (9347, 9346, 9348, 6346, 2440). On V1 each of the MFIOP's disk units
answers as its own type where V1R1 knows it (the 6100-015, or the 9335-B01, which the catalog
also offers), and any other as a 9335-B01; the tape unit answers as a 6346-001 whatever the
machine declares. The image and the drive are unchanged; those answers are stand-ins. A B10's
configuration list shows two 6100-015s on the MFIOP, and `init --model B10` declares both (`--remove-disk-unit 2` takes the second out). The disks and the tape, and their controller entries, name microcode
loads in the resource scan table: a disk the loads of its class in V1R1's disk table (the
9335-B01 82700281 and 82700201, the 6100-015 82700381 and 82700301), the tape 82700381 and
82700301. V1R1 looks a controller's load up by that id before an IPL or an install, and builds
a resource only for an entry that names one.
It then writes the disk controller's VPD record (0x0331, kept and answered by later reads) and
downloads the load (0x2033 pieces and 0x0400 on the disk connection at run time, 0x0A11 to the
IOP's control function from the stand-alone install); the emulated controller runs no
microcode, so the data is dropped. Read DASD Parameters answers a microcode area of 0x100
blocks at +0C, which the stand-alone install compares with the unit's load. The load ids and
the area's size are values V1R1 accepts, not known ones.

A B10 installs V1R1 from its SAVSYS cartridges and the B10's model-unique LIC tape, or the
stand-in for that tape which `init` composes (`b10/storage/model-unique-lic.tap`):

```
solstice init b10 --model B10 --main-store 16 --station 0.0=3196-A1:2323
solstice boot b10 --ipl D --keyswitch M --tape v1-savsys-1.tap
```

From there follow the usual procedure for a licensed internal code install. The install asks
for the model-unique tape (`solstice media b10 --tape load b10/storage/model-unique-lic.tap`);
change cartridges with `solstice media b10 --tape eject` and `--tape load`.

### What it lacks

* The IPL that ends V2R1's and V2R3's licensed internal code install, carried out in the same
  run: the processor check-stops in it. Start the next IPL from the disk unit afresh, as the V2
  packs do.
* The stand-alone utility of V2R1 and V2R3 shows its multi-word SRCs as 00000000 on the panel.
* The operating system's install from V2R2's tapes.
* The D02 does not take the V2R2 or V3 install tapes: the stand-alone utility of those tapes does
  not come to its function prompt on a D02. V2R2's licensed internal code installs on an A02, and
  V3R2 on the A02 and the F02.
* GO LICPGM option 1 on V2R1, installing every product of a distribution tape at once, is not
  shown to work: the products were restored one at a time.

## Experimental portable models

The 9401-P02 and 9401-P03 are selectable CISC identities for testing, not yet
qualified for installation or IPL. The F04 retains its established default
feature 2584; feature 2534 is an explicit alternative.

```sh
solstice init f04-2534 --model F04 --feature 2534
solstice init p02 --model P02
solstice init p03 --model P03
```

| Declared system | MULIC feature | MULIC lookup model | Control-store load ID |
|---|---|---|---|
| 9402-F04 (alternate) | 2534 | F04 | 818000E1 |
| 9401-P02 | 2583 | F04 | 818000E1 |
| 9401-P03 | 2031 | 00E | 84800015 |

These identifiers are from archived load-source disk observations; F04 and P02
have matching control-store payloads, while P03 differs. The P02 profile uses
the F04 MFIOP/tape configuration with a modeled 1.03 GB disk and 8 or 16 MB main
store (the P02's capacities in GA19-5486-12, p. 25). P03 reuses the 200's 917B
MFIOP, disk, memory and IPL package defaults, including tape position 07 already
modeled for the P03. These device selections and the mapping of the MULIC lookup
model into VPD are provisional, not a complete description of the original
hardware. The machine exposes its own display model (P02 or P03) separately.

Start with a fresh machine per identity, boot from suitable OS/400 installation
media, and supply matching model-unique LIC media if requested. Record whether
Restore LIC completes, whether OS/400 installs, and whether a subsequent
disk IPL succeeds. Do not change the identity of an existing installed machine
for this test. No IBM media is included.

## The bus

The bus is the path from the processor to the service processor and the MFIOP. On the real
machine it is the system bus, bus 0. The cards sit in numbered positions on it. The processor
reaches a card by its bus unit number. The card answers with a message or with a completion.

### What it does for the guest

The guest talks to the bus through a 64-byte operation block. Instruction `0D e8` hands the
block over and waits. Instruction `0D e7` hands it over and runs on. The block's command byte
names the operation. When the operation is done, the bus writes a completion byte into the
block.

| command | the operation | completion |
|---|---|---|
| `01` | an IPCF request (the form a guest I/O request takes on the bus) to a unit's connection; the request block is at the address in the operation block | `01` |
| `02`, `42` | a message to a unit, or a direct select to a card position | `03` |
| `03` | a transfer between main store and the storage of the service processor | `01` |
| `86`, a read | a bus control register read | `03` |
| `86`, any other | a bus control register write, OR or AND | `01` |
| `84` | a bus control register write | `01` |

Two completions differ from the table. On a disk IPL, a synchronous IPCF request completes with
`02` instead of `01`. A direct select to an empty card position completes with `04`.

The data byte of a `86` operation tells a read from a write. A read has `A` in the low nibble.
The bus models no bus control register. A `84` operation, and a command byte the table does not
list, completes with `01` and changes nothing else.

**Direct selects.** A direct select addresses a card position rather than a bus unit. Position 1
answers with the immediate status of the MFIOP. A position with no card completes with `04`. The
licensed internal code passes such a position by with no recovery. When a console is declared,
position 2 holds the twinax workstation function of the MFIOP. The licensed internal code writes
a bus unit address to that position. The workstation function answers at that address from
then on.

**Messages.** A message names a unit and a port. The guest uses three:

| unit | port | what the message is |
|---|---|---|
| 0 | maintenance | a service processor function |
| 1 | IPL | an IPL message to the MFIOP |
| 1 | transport | the bus transport's own exchange |

Each unit answers with a message of its own. The answer is posted on the processor a fixed
number of steps after the request.

| answer | steps after the request |
|---|---|
| the reply of the service processor | 100 |
| the start message of the service processor | 200 |
| the answer of the MFIOP | 300 |
| the answer of the MFIOP to an asynchronous request, on a disk IPL | 100,000 |

The long delay on a disk IPL lets the tasks queued behind the requester run first. With a
shorter delay the guest loses a message the service tools send. The task the message is for
first runs only after the message arrives, and its start clears its queue. The service tools
then wait for ever. No delay is a measurement of a real unit. Each delay keeps the licensed
internal code's own ordering, and each is the same in every run.

**Transfers.** The processor's two-way traffic with the storage of the service processor goes
over the bus as plain transfers. The I/O configuration table and the IPL parameters are read
that way at every IPL. The words of a multi-word reference code are written that way, before
the message that shows them.

### How you use it

| where | what you see |
|---|---|
| declaration | Nothing of its own. The units it joins are declared, not the bus. |
| commands | None. Only the guest reaches the bus. |
| log | `BUS\|` lines for an operation no unit answers. `SP\|` storage transfers, with `[log] sp_trace = true`. The run banner's `BRIDGE\| not RISC:` lines ([the appendix](#where-it-answers-otherwise-than-the-risc-machine)). The answers the MFIOP translated are counted on the stop block's `cisc` line ([The MFIOP](#the-mfiop)). |
| files | None of its own. The state of the bus is the `CBUS` section of a snapshot. |

### What it does not do yet

* A message to a unit nothing answers is logged and left unanswered.
* An IPCF command that the controller behind a connection would hold pending stops the run. No
  command of the install or the IPL does so.
* A bus control register read sets one bit in the response, bus operational, and nothing else.
* Nothing raises the processor's external line. The bus's events are delivered when the
  processor asks for them.

### Where the code lives

`solstice-machine-impi`, type `CiscBus`. It implements the processor's
`solstice_cpu_impi::system::Bus`. Each unit's answer delay is a constant in `latency`.

## The service processor

The service processor is the small computer inside the AS/400 that controls the big one. It
owns the control panel, the battery clock and a few kilobytes of storage that survive a
power-off. On a 9402 it sits on the same card as the I/O processor. It answers on the bus as
unit 0.

### What it does for the guest

The licensed internal code reaches the service processor two ways. It reads and writes the 64 KB
of service processor storage directly, through a bus transfer. It also sends the service
processor 12-byte messages and waits for the reply to each. The fourth byte of a message names
the function. Through these two paths the guest does the following.

* It reads the I/O configuration table and the IPL parameters at the start of every IPL.
* It shows a reference code on the control panel.
* It reads the keylock position.
* It enables and disables panel functions for the operator.
* It reads and sets the battery clock.
* It writes the type of the next IPL.
* It writes the vital product data of the system.

The service processor keeps the vital product data and the IPL parameters across a power-off.
The next IPL reads back what the last one wrote. The service processor writes the model's
declared machine type (9402 or 9404) and 4-character SP model into that data at every IPL,
because the system password check reads them.

The guest can ask the service processor for a new IPL, as the end of the licensed internal code
install does. The service processor then ends the current IPL. It starts the next one from the
load-source disk, in the same run, with the IPL parameters the guest staged. The guest can also
ask for the processor's power to go. The run then ends, or the machine stands by.

An operator's panel function reaches the guest as a message from the service processor. The
message carries the function number. A function the guest has not enabled is refused, as the
real panel does nothing.

The service processor is the run's one service processor, shared with the RISC machine. Its
panel words, keylock, IPL type, battery clock and store are the same device's. Only the storage
map and the reply format belong to this machine.

### How you use it

| where | what you see |
|---|---|
| declaration | `init --serial` sets the serial it reports. `[clock] tod_start` sets where the battery clock starts. `[clock] service_processor_ticks` keeps what the system writes to the clock. |
| commands | `solstice panel DIR keylock N`, `ipl-type A`, `power on`, `power off`, `cpfunction N` |
| log | `SP\|` lines in the trace. Every message and storage transfer, with `[log] sp_trace = true`. An `SRC` event in `events.jsonl` when the guest shows one. A `RUN` event when the guest asks for an IPL or the power off. |
| files | `storage/sp-nvram.json` holds the storage that survives a power-off, the vital product data of the system among it. |

### What it does not do yet

* A message the shared service processor has no answer for is acknowledged with return code 0
  and no data. Each one is counted and named in the trace.
* The panel status reply carries the keylock but not the IPL type.

### Where the code lives

`solstice-machine-impi`, type `SpUnit`, over the shared service processor in `solstice-sp`.

## The MFIOP

The MFIOP is the multi-function I/O processor. It is the one card of a 9402 that holds the
disk units, the tape unit and the twinax workstation port. It is bus unit 1. When a
console is declared, the twinax workstation function on the same card answers as a second bus
unit of its own.

```mermaid
flowchart TB
    MFIOP[MFIOP, bus unit 1<br/>card type 2642-001] --- CTL[IOP connection<br/>resource table, vital product data]
    MFIOP --- TAPE[tape unit 6335-001<br/>over a .tap cartridge]
    MFIOP --- DISK[disk units, one the load source<br/>over storage/dasd0.qcow2, ...]
    WSF[workstation function, bus unit 2<br/>type 2661-001] --- CONS[console, station 0.0]
    WSF --- PRT[printers, port 1 and up]
```

### What it does for the guest

The guest reaches the MFIOP three ways.

| the guest sends | the MFIOP answers |
|---|---|
| a direct select to its card position | its immediate status |
| an IPL message | a message on the same port, with the function's acknowledgement |
| the bus transport's test | a message on the same port, with the guest's own bytes echoed |
| an IPCF request to a connection the guest has opened | an operation end, from the controller behind the connection |

An IPCF request is a request block at real addresses. It carries its request descriptor, its
out-of-line descriptors and its continuation descriptors. The operation end carries the request
id the guest put in its operation block.

**The controllers.** The controllers are the ones the RISC IOP model uses, unchanged. The
licensed internal code sends its tape and disk the same IPCF commands that the RISC licensed
internal code sends. The IOP connection answers the resource scan table and the vital product
data of each resource. The table lists these resources:

* the card itself
* a controller in front of each storage device
* each disk unit, at its position
* the tape unit
* with a console, the workstation function, the console station and the printers

Each disk unit's entry carries the flag of a CISC disk unit, and on a disk IPL the load source's
entry alone carries the load-source flag. The workstation function's entries carry its type,
the model's: V2R1 classes the IOP by it.

**The tape unit.** The tape unit reads a SIMH `.tap` cartridge, or an AWSTAPE `.aws` one. A
read-only file is a write-protected cartridge. A tape read can come up short or meet a tape mark. The MFIOP reports
either in the form the tape driver of the licensed internal code reads. On a disk IPL the tape
connection holds after a tape mark or the end of data, until the guest's Continue. The guest's
read-ahead then does not move the tape past the mark. The unit reports its type's write format:
*QIC525 for a 6378 and *QIC1000 for a 6343, in its tape parameters and its vital product data, and
the 6380's *QIC2GB for the others. A write with modifier 0x40 stores the block SNA-compressed, and a
read with modifier 0x40 expands it.

**The disk units.** Each disk unit is a DASD image of 520-byte sectors: 8 header bytes and 512
bytes of data. A blank image holds no cluster of the unit, so the host pays only for what is
written. The initialize command completes at once. A request reaches the unit by its position's
address; the load source is the unit a request that names none reaches.
Every read and write is reported to the machine's observers. That is how the front panel shows
disk activity.

**The workstation function.** The workstation function serves the console on port 0 and the
printers on the ports after it. A printer is activated on the logical unit after the console's,
in the order of the printers. What the display sends back goes to the guest as requests the
function originates. The guest lends the function storage pages. The function writes each
inbound record into them and announces it. A record's data goes in 512-byte pieces, one page
and one descriptor each, as the guest's own outbound records carry data. Each inbound request
asks for a response. Each carries the one form byte that every release takes.

**Translations.** Where the licensed internal code accepts only another answer than the RISC IOP
model gives, the MFIOP translates the request or the answer. The stop block's `cisc` line counts
these translations, one count per kind. The appendix lists them
([Where it answers otherwise than the RISC machine](#where-it-answers-otherwise-than-the-risc-machine)).

### How you use it

| where | what you see |
|---|---|
| declaration | `[disk_unit.N]`, one of them with `load_source = true`. `[tape]`. `[station."0.0"]`, the console. `[printer."P.S"]`. `[iop] type = ""`. |
| commands | `solstice media DIR --tape load TAP`, `--tape eject` |
| log | `IOP\|` lines for messages and commands. `IPCF\|` for a request. `WS\|` for the workstation function. `BUS\|` for a direct select. The stop block's `cisc` line, which counts the translations. |
| files | `storage/dasd0.qcow2`, the image of the first disk unit, and each other unit's image. `printers/P.S/` in the machine directory, one text file per spooled file ([Printing](running.md#printing)). |

### What it does not do yet

* No optical unit and no LAN port on the card (the LAN IOP is a card of its own: [The 2625, OS/400
  V2's LAN IOP](#the-2625-os400-v2s-lan-iop)).
* No vital product data of the 6341's or the 6335's own: their units answer the generic record.
* A printer on port 0 beside the console keeps the console from activating. Declare printers on
  port 1 and up.
* A command the RISC controller would hold pending stops the run.

### Where the code lives

`solstice-machine-impi`, types `Mfiop` and `MfiopDeclaration`, over the `IopControlIoa`,
`StorageIoa` and `WorkstationIoa` of `solstice-iop` and the disk unit, tape unit and display of
`solstice-devices`.

## The 2617 LAN IOP

The 2617 is a LAN IOP with one Ethernet port. It is a card of its own on bus 0, at card
position 3. On the real card the port runs IBM's Acme LAN stack: the LLC, logical program
`A1000040`, above the Ethernet MAC/LAP, `A1000049`. The emulator replaces that stack whole. It
answers what the system asks of the card over IPCF, and it keeps the Acme link's state behind
those answers ([The Acme link](#the-acme-link)). No Acme record reaches the
system, and no Acme record reaches the RISC port's Bali codec.

```mermaid
flowchart LR
    VLIC[VLIC line driver] -- control connection 0005/0005 --> CTL[RST, VPD, Activate]
    VLIC -- LLC connection 0001/0001 --> LLC[the port's LLC]
    LLC -. GetConfig, status .-> VLIC
    CTL --- ACME[Acme link<br/>link state]
    LLC --- ACME
```

### What it does for the guest

The card answers the bus as the MFIOP's workstation function does, at its own bus unit:

| the guest sends | the 2617 answers |
|---|---|
| ReadImmStatus to card position 3 (mask `1000`) | immediate status `01 40`: present and loaded |
| WriteAddress to card position 3 | nothing; the card answers at that bus unit from then on |
| IPL message GLD | LID `A1000049` at `+4` (chosen: the IOP load is not modelled) |
| IPL message ISL | accepted; the card then reports itself loaded (OLC) |
| the BUIP | the guest's bytes, `+6` bit `08` (remote storage) set, `+8` the type `2617` in EBCDIC |
| an IPCF request | an operation end, from the control controller or the port |

**Enrolment.** The system opens the card's own connection with RISC's IOP-control selector
`0005/0005`, assigns its focal point with `07FF`, reads the resource scan table (`0332`) and the
vital product data of each resource (`0330`). The table lists two resources, each `2617-001`:
the IOP (`FFFFFFFF`, the narrow form) and its port (`00000000`). The system takes a 2617 for a
communications IOP that also attaches work stations, and for such an IOP with a narrow entry it
builds the adapter (`00FFFFFF`) itself; an adapter entry from the card would be a second adapter
under the same key, and with it the system varies on the tape before the console and loses the
console during the operating system's install (A9002000). On an A02, OS/400 names the three
`CMB02`, `LIN01` and `LIN011`, all operational.

**Varying a line on.** An Ethernet line description on `LIN011` varies on in this order. Each
step's record is given with its offsets; a field not listed is zero or not read.

1. **Activate**, `0AA3`, on the control connection. The block:

   | offset | value |
   |---:|---|
   | `+00` | `002C`, the length |
   | `+02` | `0AA3` |
   | `+04` | `40` |
   | `+06` | `0014`: the name is 20 bytes, in the DATA-OUT |
   | `+18`, `+24` | `A1000040`, the LLC program |

   The DATA-OUT, 20 bytes: `C5E3C8D3D3C3C1C5 004DA600 00000101 00000000`, the name `ETHLLCAE`
   in EBCDIC and twelve bytes not decoded. The port answers status `01000000` (byte 0 = 1, a
   completed activation) and the activation id at reply blob `+0`. With status 0 the system
   opens nothing to the activation.

2. **GetConfig**, `0AA2`, from the port, on the control connection: the LLC asks for its
   configuration. The block is `001C 0AA2`, `+4` `80`, `+6` `0010`, `+8` the first 16 bytes of
   the Activate's name, `+18` the DATA-IN length. The system answers in the DATA-IN, `42` bytes:

   | offset | value | meaning |
   |---:|---|---|
   | `+00` | `0103` | not decoded |
   | `+04` | `05D8` | 1496: by its value the largest frame |
   | `+14` | `05F0` | 1520: not decoded |
   | `+18` | `025C` | not decoded |
   | `+1E` | `0010` | the length of the name that follows |
   | `+20` | `ETHMACAE` `004DA600 00000101` | the name of the layer below, the MAC, in the Activate's form |
   | `+30` | `0008` `MACSAP01` | a name of 8 characters, not decoded |

3. **GetConfig** again, naming `ETHMACAE`: the MAC asks for its own. The answer has the layout of
   the RISC port's MAC configuration (the RISC `0C31` answer from its `+42` on): `+00` the
   line's adapter address (zero: the adapter's own), the halfword `001E` at `+74`. The port takes
   its station address from `+00`.

4. **Open** of the LLC connection: selector `0001/0001`, the activation id at open `+0E`. On the
   MFIOP `0001/0001` is the disk's selector; on the 2617 it is the LLC's. The link comes up as
   the LAP initializes, internally, and is `Ready`.

5. **Status**, `4D1A`, from the port, on the LLC connection, after the open's operation end. The
   block is `001C 4D1A`, `+6` type `0005`, `+0C` code `12002000`, the RISC port's
   port-operational code. The system answers with a positive response. Code `12002001` is answered
   the same way. Code `12001000`, the RISC MAC layer's, gets no response, and the system then
   closes the LLC connection (`2100`, then `2200`).

6. **Open** of a second connection to the LLC, selector `0080/0080`, after the first status is
   answered and the MAC's `0001/0001` is open. The SAPs, the IP assist and the MIB records run
   on it. It joins the controller, which stays `Ready`, and the port's status goes on it too, as
   the RISC port's LLC sends its status on every connection open on it. The system answers it
   as it answers the first. Then the system opens the MAC's data connection, `0003/0003`, and
   the MAC's status, `12001000`, goes on it.

**The requests the port sends.** They go the way the workstation function's inbound records go.
The port asks for storage (`C0 06`). The system lends pages (`C0 07`). The port writes the
request into a page and announces it with an F0 function `81` message. The record is `LLLL 0001`,
then the system's own id of the connection, `10000080`, the request id, `0`, and the reply
record's page, followed by `3000 LLLL` and the block, and for a GetConfig a DATA-IN descriptor
`4800 LLLL` and its page. The system answers on the bus transport, `+4` the request id: `C0 02`
after a GetConfig and `C0 42` after a status.

**Varying the line off.** `0AA4` Deactivate, or the close of the LLC connection, detaches the
link. A second deactivation does nothing.

### The Acme link

The link is the port's state, in `solstice-iop::acme::link`: `Detached`, `Ready` or
`Stopping`, with the station address. The LLC connection's open readies it, a link loss stops
it (reported once), and a deactivation detaches it. The trace records each transition, the
states before and after. The IOP's own raw timers and SAP state machine are not modelled: the
port answers each request when it is asked, so no deadline is ever armed.

The lower Acme interface, `0390`-`0394`, is decoded by `solstice-iop::acme::codec`, which a run
that executes the IOP's own task would use. Its records are read from m68k guest storage
through checked big-endian views. A record shorter than its minimum extent is refused, and so
is a pointer that is unmapped or wraps. An operation Acme does not define is refused with its
code and record address.

| record | minimum | fields |
|---|---:|---|
| `0390` LAP initialize | `12` | `+04` tag, `+06` op, `+08` connection value, `+0C` correlation, `+10` correlator |
| `0390` result | `24` | `+0C` status, `+10`/`+14` not decoded, `+1D` media byte, `+1E` station address |
| `0391` transmit | `2C` | `+0C` frame address, `+10` frame length, `+18` address of the six destination bytes (`+26`) |
| `0392` receive | `26` | `+14`, `+18` optional bytes' address, `+1C` their count, `+1D`, `+1E`, `+20` source address |
| `0393` open SAP | `1C` | `+0C` interface context, `+10` correlator, `+12` SAP class, `+15` SAP, `+16`, `+1A` |
| `0394` close SAP | `1C` | `+0C` interface context, `+10`, `+14` = 1, `+15` SAP, `+16`, `+1A` |
| LCS completion | `14` | `+0C` status, `+10` the correlation the pending operation is found by |

The SAP class is 2 for SAPs `00` and `AA`, 1 for `E0` and `FF`, and 0 otherwise. A nonzero LCS
status 1-6 is the upper task's `39003210`-`39003260`, any other `39003200`.

**Once the line is up.** STRTCP and the traffic after it:

* The system opens SAPs (`0C0D`) and reads the MAC configuration (`0C31`). It registers a
  connection for a SAP's unit data (`0C0F`) and deregisters it at the end. The CISC record has
  a `28`-byte block and room for five entries.
* The IOP's IP assist: its parameters (`0700`, the checksum fills among them), the ARP cache
  (`0710`), datagrams out (`0720`) and up (`4720`). Its records are the RISC port's. Its ARP
  entries age as the RISC port's do: `0102` is CHGTCPA's ARP cache timeout in 15-second units
  (`0014`, 5 minutes, as shipped), and with `0103` = 1 an entry idle that long is deleted.
  CHGTCPA on a running system sends the whole list again.
* The MIB set (`0732`) and get (`0730`, 18 MIB-II counters, the RISC port's code).
* The SNMP agent (`CHGSNMPA`, `ADDCOMSNMP`; STRTCP starts it) reads part of MIB-II from the
  card, one variable a request, on the `0080/0080` connection: by get (`0730`) the interface
  counters ifInOctets, ifInDiscards, ifInErrors, ifOutOctets and ifOutUcastPkts and the IP
  error counters, and by get-next (`0731`) the ARP cache's tables, `at` and
  `ipNetToMediaTable`. The rest of MIB-II is the system's own: ifInUcastPkts is 0 in V3R2's
  answer though frames come in. A get-next names one column and the interface's index (`2`),
  then the entry it had; the card answers the next entry of that column in address order, with
  its OID in place of the one asked, or no such name past the last. A value record is
  `{u16 length, u8 flag, u8 type, value}`: flag 1 and the application tag (Counter 1,
  IpAddress 0), or flag 0 and the universal tag (Integer 2, OctetString 4). On the MAC's
  `0003/0003` connection the agent reads the dot3 statistics (tree `12`, `dot3StatsTable` 1-11,
  13 and 16, the RISC port's answers, 0 on the virtual wire) and asks get-next of
  `dot3CollTable`, which has no entry.
* Unit data that is not IP goes out as `0D11` and up as `4D11`. The card takes frames to its
  station address, the broadcast address and the line's group addresses (`GRPADR`), which the
  MAC's configuration names at `+09` (the count) and `+0A` on, as the RISC port's does; a frame
  to another group is ignored, save an IPv4 datagram, which the IP assist looks at. A group or
  reserved address (`+00`) is not taken as the station's: the adapter keeps its own. V3R2's
  CHGLINETH lets neither through.
* IPX is the system's own: STRIPX activates nothing on the card. A circuit registers its
  frame type's SAP for unit data (`0C0F`) and its packets are unit data: `*ETHV2` as Ethernet
  II type `8137` on SAP `00`, `*SNAP` on SAP `AA` behind the SNAP header `000000/8137`.
  `*ETHNTW` (Novell's raw 802.3, only on a line with `ETHSTD(*ALL)`) registers the type user,
  SAP `00`, and sends what `*SNAP` sends; the card carries it raw both ways (declared): a raw
  802.3 frame goes up on the type user as Ethernet II `8137` would, and a SAP `AA` send with the
  SNAP header `000000/8137` from a connection that holds the type user's unit data and not SAP
  `AA`'s goes out raw, the length field the packet's. The card counts IPX by framing for the
  end-of-run summary; a raw frame no connection takes on the type user is dropped, counted and
  the first noted.
* The communications trace (STRCMNTRC, ENDCMNTRC): the start (`0101`) and stop (`0103`) are the
  RISC port's, and its buffers go up as `4101`. The records are the CISC system's: the frame
  between the sequence and direction bytes and a 10-byte trailer, `{u16 the frame's length,
  u32 0, u16 the IOP's clock in tenths of a second, u16 the record's length}`. The clock runs
  at the processor's time and wraps at 6553.6 s; PRTCMNTRC prints it as the record timer. The
  stop names no DATA-IN, so the IOP's clock is not read back.
  PRTCMNTRC prints only 802.3 frames by default; TCP/IP's and IPX's Ethernet II frames need
  `FMTETH(*YES)` (the report's "Select Ethernet data" line says which were taken).
* At the vary-off the system closes every SAP (`0C0E`). The port retires a connection at its
  close's complete phase (`2200`).

Every record the card sends is padded to whole doublewords, and its elements start on
doubleword boundaries; otherwise the system takes the record without routing it, or refuses it
with function `82` (on a word boundary only, it reads a `4c20`'s next element from inside the
block). The card holds a request's pages until the system completes the request, and
asks for more storage (`C0 06`) when the lent pages run short.

### The 2625, OS/400 V2's LAN IOP

OS/400 V2R1 knows no 2617: with one, its line's vary-on ends with the IOP not operating. Its
Ethernet IOP is the 2625, and `[lan] type = "2625-001"` declares the same port as that card, at
the same card position, with the same wire. The 2625's records are mostly the 2617's: the
activation's configurations, the port's status, the link stations, unit data out and in. Where
V2R1 sends its own, the port answers it (`solstice-iop::acme::v2`):

| V2R1 sends | the 2625 answers |
|---|---|
| the resource scan table (`0332`) | three resources, each `2625-001`: the IOP (`FFFFFFFF`), its adapter (`00FFFFFF`) and its port (`00000000`). V2R1 builds no adapter itself, and without one it faults on the port's entry. |
| Activate (`0AA3`) of program `A0100048`, twice | the one program is the LLC and the MAC both: an activation named `ETHMAC...` is the MAC's, any other the LLC's |
| `0C0D`, a 0x0E-byte block and a 0x46-byte record | one SAP opened: the SAP at record `+0x18`, its type at `+0x17`; the system's number for the SAP is block `+8` |
| `0C04`, block `+0x0C` `0000` or `8000` | the connection registered for the last SAP it opened: its unit data (`0000`) or its station events (`8000`). The reply's blob carries the system's number for the SAP, a word at `+8`. Another `+0x0C` is refused with `33002040`, as `0C05` refuses it. A registration from a second connection on a SAP another holds stops the run (V2R1 registers both from one). |
| `0C05`, the same block (`ENDSBS QTCP`) | that registration undone: unit data (`0000`) or station events (`8000`), on the SAP the sending connection holds it on. Status `33002AAB` when it is not registered, `33002040` for another `+0x0C`; the blob as `0C04`'s. |
| `0C0E`, a 0x0C-byte block (the line's vary-off) | one SAP closed, with its link stations: the one the sending connection opened first that is still open. Status `13002ABC` when it still held a registration, else 0; the blob `CC0E`. The vary-off sends `0C0E`, `0C05` (unit data), `0C0E`: SAP 04 closes, SAP 00's unit data is undone, SAP 00 closes, each with status 0. |
| `0C31` asking 0x70 bytes | 0x2C bytes: the frame size at `+2` (1500), the station address at `+6`. A DATA-IN too short for them stops the run. |
| `0442`, `0444`, `0445` | completed, nothing done |
| unit data (`0D11`) naming handle 0 | sent on the SAP the sending connection registered for unit data; a connection holding unit data on more than one SAP stops the run |

On a D02 with V2R1 and its TCP/IP (5738-TC1) installed, an Ethernet line on the port
(`CRTLINETH ... ETHSTD(*ETHV2)`) varies on; `ADDTCPLNK`, a default route
(`ADDTCPRTE NETWORK(*DEFAULT) FIRSTHOP(*HOME)`) and `STRSBS QTCP/QTCP` start TCP/IP; PING runs
both ways, and FTP logs on, lists, stores and retrieves a member over the host's TAP interface.
`ENDSBS QTCP` (`*IMMED` or `*CNTRLD`), the line's vary-off and vary-on, `STRSBS` again and
`PWRDWNSYS` complete, and PING runs again after the restart.

V2R1 opens the SAPs one at a time and never learns a handle for one: its `0C04`, `0C05`, `0C0E` and its unit
data name handle 0, and the port finds the SAP among those the sending connection opened or
holds. A handle-0 command that fits none of them ends with a status; one that could mean more
than one stops the run, as do a second open of a SAP already open and a `0C05` naming the
handle of a SAP whose registration another connection holds. A snapshot carries the card: a state saved as a 2625 does not resume
under a `2617-001` declaration, nor the reverse.

What runs over the 2625 is TCP/IP on an `*ETHV2` line. SNA over the 2625 does not connect yet:
the SAPs V2R1 opens carry no LLC type 2 flags for the port, so an APPC controller's link
stations are not offered or taken. A line with `ETHSTD(*IEEE8023)` or `*ALL` has not been run;
a connection that holds unit data on more than one SAP stops the run at its first unit data. The fields of `0C0D`'s record past the SAP and its type, of `0C31`'s answer past the
frame size and the station address, and what `0442`-`0445` ask, are not decoded. V2R1's FTP
server takes active-mode (PORT) transfers; a passive-mode data connection is refused.

### How you use it

| where | what you see |
|---|---|
| declaration | `[lan] type = "2617-001"` (OS/400 V2: `"2625-001"`), its wire as the RISC port's: `tap = "sol3"` (a Linux TAP interface), a vmnet `mode` (macOS; on Windows the mode's TAP interface), or none ([configuration.md](configuration.md#the-cisc-machine-a-9402-a02)) |
| snapshot | `solstice snapshot DIR` keeps the card's port whole, as the RISC port's: a line varied on, TCP/IP started, its SAPs, ARP entries, counters and the requests the system has not completed. `boot --resume` attaches the `[lan] tap` again; a frame on the wire at the snapshot is lost, as on a real cable. |
| log | `LAN2617` (a 2625: `LAN2625`) before every line of the card. `LAN\|` for its requests and the system's answers. `ACME\|` for the port and its link. `LAN\|` at the boot names the station address and the media byte. `[log] lan_trace` (`--lan-trace`) governs the per-frame lines as it governs the RISC port's: `quiet` (the default) prints the first 8 of each kind and counts the rest, `verbose` prints every one. A line marked `!` (a loss, a refusal) is always printed. |
| events | the RISC port's LAN events: the wire's reader ended, and the panel's `lan` line (the TAP, the address, the link) |
| panel | LAN IN and LAN OUT meters, frames in and out |
| end of run | the LAN port's summary, by the RISC port's counters: frames in, out, dropped, ignored (another station's), discarded (nothing took them), ARP datagrams dropped unresolved, looks at the wire; IPX frames up and out and raw 802.3 IPX frames nothing took, when there were any |
| debugger | the CISC machine's command-line debugger ([debugger.md](debugger.md#the-cisc-machines-debugger)). The `LAN\|` request lines name the page each record up is written in; `wa r:PAGE 40 r log` on the pages the system lends the card logs every instruction that reads a record the card sent, without pausing the machine |

### What it does not do yet

* The LAP initialization's media byte is declared 0. Which value names Ethernet is not proved.
* The IOP load is not modelled: the LID GLD names is not checked against the load source.
* What the RISC port answers and the 2617 does not yet decode: the adapter statistics (`0442`),
  the ARP cache's dump (`0712`) and the parameters' read (`0701`). V3R2 has not sent them on
  this path. A record the card does not decode stops the run with its bytes. SNA's 802.2 link
  stations are served, by the RISC port's station layer (`solstice-iop::lan::stations`): APPC
  controllers between a V3R2 and a V4R5 partner bind and exchange over the card.
* The link's state is not modelled as the RISC port's is. The card watches the host wire's
  link and fails the adapter at once when a link it has had goes down; the RISC port waits
  for its transmits to lose carrier. A link not yet up when the wire is attached (a TAP
  interface or bridge port still coming up, at a boot or a resume) is no loss: the card waits
  for it and the line stays up.
* IPX's `*SSAP` circuit does not work. The line may not list SAP `E0` (ADDIPXCCT refuses the
  circuit on a line that does), and with a line that does not, the circuit fails at STRIPX
  before the card sees a record: no SAP `E0` is opened or registered, whatever the line's
  other SAPs.
* The raw 802.3 send rule takes one connection's registrations as its circuit's: a line with
  `*SNAP` and `*ETHNTW` circuits whose IPX shares a connection sends both as SNAP.
* A RISC machine with SPD I/O carries a 2617 only under the hardware environment, where the
  system's slot walk finds it ([The 2617 LAN IOP](architecture.md#the-2617-lan-iop)); the
  simulator environment refuses it.

### Where the code lives

`solstice-machine-impi`, `Mfiop` with `Function::Lan` and the bridge's `deliver_up`;
`solstice-iop::acme`: `codec`, `guest`, `link` and `port`, with `risc` for the
RISC machine's card and `solstice-iop::lan::stations` for the SNA link stations.

### The card on its own code

`[lan] code = "own"` ([configuration.md](configuration.md#the-cisc-machine-a-9402-a02)) puts the
card itself in the machine in place of the port described above: `solstice-lan-iop` is its
board, and what answers the system is the code the card ships with, not the emulator.

| part | what it is |
|---|---|
| processor | a Motorola 68000 (`solstice-cpu-m68k`) |
| storage | two banks of 4 MB, and a 64 KB boot ROM at `C00000` |
| bus adapter | a mailbox for the messages each way, a ring the system's messages land in, and a data mover that copies between the system's storage and the card's |
| Ethernet controller | an Intel 82596 (`i82596.rs`): its control blocks are in the card's storage; frames go to and come from the machine's wire, the same `[lan] tap` |
| timer and control | a level-1 timer, parity and bus-error reports, the glue around the controller |

**Where the code comes from.** Nothing of it is in the emulator. The boot ROM is read from your
V3R2 install tape by `solstice init --lan-code-from TAP` (the tape's QFILEMCD carries the code
of every card) and kept as `storage/lan-2617.rom`. Everything else the system gives the card
itself, as it does a real one: at the IPL the ROM names a first load and the system pushes it
from the load source, that load asks for the next, and so through the card's diagnostics to its
base program; at a vary-on the base asks for the LLC program and that for the MAC program, and
the system downloads each. The card's station address is the one `[lan] mac` or the system
unique ID gives, written where the ROM keeps it.

**What is different from the port that stands in.**

* The card runs its diagnostics at every IPL and the system waits for them: two to three
  minutes at `C6xx4101`, with nothing on the console. A QA pack's stall limit has to allow it.
* The card has a clock of its own. Its processor runs 2,000,000 instructions for each second
  of the machine's time, the system processor busy or waiting, and is run up to the machine's
  time whenever the machine looks at it; its timer counts 10 microseconds, so the tick its
  code keeps is 100 ms. The wire's 10 Mb/s is reckoned in the machine's time too.
* The system knows the card's adapter and port by other resource addresses (`E0FFFFFF`,
  `E000FFFF`) than the stand-in's. A disk installed with one and then IPLed with the other
  finds a new adapter and port (`LIN02`, `LIN021`) and lists the old ones as failed. A disk
  installed with the card on its own code names the port `LIN011`.
* Every protocol the card's code carries is there because the code is: nothing is decoded by
  the emulator between the system's requests and the frames on the wire.

**What you see.** The card's lines in the trace begin `2617|`: the ROM's power-on tests, each
message between the card and the system, each request and its end, the mover's transfers, the
first frames each way, and every 20 million steps a count of frames in, out and lost. A
snapshot holds the card whole (its storage, its processor, its controller), and
`boot --resume` goes on from it.

**What it does not do yet.**

* A unit reset of the card is not modelled (nor is it for the stand-in): the card is powered
  once, when the machine is built, and again at a re-IPL.
* The controller's dump and diagnose commands report done without their contents; group
  addresses are taken all or none, by the configuration's bit, not one by one.
* A request whose record the system sends in pieces reaches the card joined. What follows the
  link between the pieces on a real machine is not known.
* The wire's link going down is not told to the card: the controller has no carrier input yet.
* The card's interrupt level for the controller (6), the pace of the wire (10 Mb/s) and the
  card's speed (2,000,000 instructions a second, a 68000's order) are chosen, not measured.

### The 2507 on its own code

`[mfiop] code = "own"` ([configuration.md](configuration.md)) puts a 9404 B10's 2507 MFIOP itself
on the service side of the bus, in place of the service processor and MFIOP that stand in for
it: `solstice-mfiop-2507` is its board, and what IPLs the processor and answers the system is
the code the card ships with.

| part | what it is |
|---|---|
| processor | a Motorola 68000 (`solstice-cpu-m68k`) |
| storage | 2 MB with check bits, the ROM's address range (the emulator's stand-in answers there), nonvolatile storage for the card's and the system's records, a real-time clock |
| bus adapter | the messages each way, buffer storage, and DMA channels that move between the system's storage and the card's devices |
| SCSI controller | the disk units and the tape unit as targets (`scsi.rs`, `disk.rs`, `tape.rs`) |
| control panel | joined to the card by a link of four-byte frames; its keys, keylock and display are the machine's panel. The emulator's stand-in (`panel_standin.rs`), or the panel's own 8051 on a firmware image of yours (`solstice-cpu-mcs51`) |

**Where the code comes from.** The card's program is the system's own: it is read from the
load source, or from the install tape at a type D IPL, as on a real machine. The card's ROM is
not on any media, so the emulator stands in for it (`rom_standin.rs`): the ROM's address range
holds no instructions, and when the card's processor arrives there the emulator does what the
program expects of the ROM. At power on that is the ROM's start-up: it asks the panel for the
IPL the operator chose, reports its progress to the panel, scans the disk bus, loads the
program and starts it; afterwards it is the handful of services the program calls. A service
the stand-in does not have stops the run and names it. What the stand-in leaves in the card's
registers and storage when it starts the program is what the program on OS/400 V1R1's install
media expects: that is the level it was taken from; V2R1's and V2R3's run on it too. A level of the program
that relies on something else the ROM leaves asks for no service, so it would not stop by
name; it would go wrong further on.

The control panel's firmware is not on any media either, and the emulator stands in for the
panel too (`panel_standin.rs`). The card and the panel exchange nothing but frames of four
bytes, so the stand-in is a small machine of states: it answers the card's requests for the
keylock, the IPL type and how the system came on, shows the card's reference codes as function
11, steps the Function display as Select is pressed, passes Enter on a function from 12 up to
the card and shows the card's answer, keeps the two bytes the panel's battery keeps, and
switches the system's power. Its times are the firmware's: a key counts when it is held for
two ticks of the panel's timer (about 64 ms), Enter blanks the display for a fifth of a second,
and the card's answer to Enter is awaited for two ticks, after which the panel shows
`11     0000 CCCC`; the trace says so each time, and an answer that comes after that is taken
and dropped. Enter on function 03 and a frame the stand-in does not know stop the run and name
themselves.

So `[mfiop] code = "own"` needs no file of yours. `solstice init DIR --model B10 --own-code`
declares the whole machine that way: the 2507 on its own program, and the 6140 workstation
controller on its own code at card position 2, with the console as its display 2.0.0 (a plain
terminal: telnet, not TN5250) and the model's 5225 printer on its cable at 2.0.1. The machine
is the B10 as it was shipped: two 6100-015 disk units, and its clocks on the host's
(`[clock] source = "host"`, the default). Without the
flag a B10 is declared on the stand-ins, which run faster; its own code is the closer
emulation and the slower one. If you have the card's ROM or the panel's
firmware as an image of your own, the card can run on either in the stand-in's place:
`solstice init --model B10 --mfiop-rom FILE` copies the ROM into the machine's storage
(`storage/mfiop-2507.rom`, 64 KB) and declares `[mfiop] rom = "image"`; `--panel-rom FILE`
copies the firmware (`storage/panel-b10.rom`, 8 KB) and declares `[mfiop] panel = "image"`.
The ROM then tests the card itself and is its own start-up and services; the panel's 8051 runs
its firmware. Nothing of either image is in the emulator, and no run needs them. A machine
that has the firmware in its storage and declares no `[mfiop]` runs the card's own code, as
before, on the stand-in panel.

**Installing OS/400 V1R1 on one.** Three commands make the machine, plug it in and open its
console:

```
solstice init b10 --model B10 --own-code
solstice pluginpanel b10 --tape v1-savsys-1.tap
telnet 127.0.0.1 2323
```

`pluginpanel` leaves the machine plugged in and powered off, its control panel in the
terminal: choose IPL type D and the keylock position Manual there, then power on.
(`solstice boot b10 --ipl D --keyswitch M --tape v1-savsys-1.tap` makes the same choices and
powers on at once.) The card's start-up takes some seconds before the system's first SRC (with
`pluginpanel`, the panel's own power-on sequence comes first: about 20 s).
From there the install is IBM's procedure for the licensed internal code and the operating
system; these are the emulator's parts of it:

| the install wants | what you do |
|---|---|
| a control panel function | the panel's own keys, `solstice panel b10 key select-up` (or `select-down`) to the function and `key enter`; or the function in one step, `solstice panel b10 cpfunction N` (refused at once for 02, 03 and 20 and up with the keylock in Normal, and for 22, the main store dump, at any keylock; a function the card has not enabled is looked for, then given up). Selecting 22 with the panel's own keys ends the run where the card asks the processor for the dump, a direct select to port D9 that the machine does not take. `panel b10 keylock M` and `ipl-type D` while the system runs turn the keylock and make function 02's selection at the card's panel (the IPL type takes the keylock in Manual). After Enter the panel shows the card's answer: `24     0000 0000` for the install (the card attempts the function), `20     FFFF` for function 20, which does nothing |
| another cartridge (the B10's model-unique tape, a SAVSYS volume) | `solstice media b10 --tape load FILE` |
| the machine IPLed again during the install | nothing: the card IPLs the machine itself |
| the installed system IPLed later | `solstice pluginpanel b10`, or `solstice boot b10 --ipl B --keyswitch N` |
| the power off | PWRDWNSYS at the console; `solstice panel b10 key delayed-off` is the panel's key |

The printer's device is made by the system's automatic configuration. Its output is paper, as
from a continuous-form printer: the cable carries print data and nothing that marks where a
spooled file ends, so everything the printer prints goes on the end of
`b10/printers/2.0.1/printer.txt` (its raw SCS in `printer.scs` beside it). Once nothing has
printed for 30 s the paper is torn off: the two files become the next numbered pair
(`000001.txt`, `000001.scs`) and the next printing starts a new `printer.txt`. Move or delete
`printer.txt` at any time to take the paper sooner; the run's end tears it off too. The console is a 3179-2, a color display; `--station 0.0=3196-A1:PORT` at
`init` names another display type (the 3196-A1 is the green one) and port for it,
`--main-store 16` more main store.

**OS/400 V2R1 and V2R3 on one.** The same machine installs OS/400 V2R1 and V2R3 from a
distribution tape (GO LICPGM option 40 or a SAVSYS cartridge). The walk is V1R1's with three
differences: the install asks for the B10's model-unique tape, as V1R1's does, and takes the same one or the
stand-in `init` composes; after
its own IPL from the new disk the system waits at C6xx4307 for the distribution tape to be
loaded again (`solstice media b10 --tape load FILE`); and the console asks for the second disk
unit on "Add All Disk Units to the System" (option 1). V2's card code walks the 2507 as one of
the system's I/O processors (bus functions CF and CE, which V1R1's does not send), sets the
card's clock, downloads microcode to the 6100 disk units (the vendor command C0, SEND
DIAGNOSTIC with a parameter list, then a 0x88-byte INQUIRY), and gives the processor scan
controls while the system runs, before the IPL that ends the licensed internal code install;
the 2507's model answers each. The system's printer device PRT01 is the 5225 at 2.0.1: keep a
printer at that address, or PWRDWNSYS ends in a check stop (a TI with 0305) instead of the
power-off. Of the bus functions of that walk the ROM answers itself, an install sends two, and
the ROM's stand-in has both: CE with subcode 70 (the program's bus routine asked for its
status, then again with a mask; no reply) and CF with subcode 01, a test of the card's path to
the system's storage: a page of zeros written at the address the message gives, eight short
pieces of a pattern over it at different offsets and byte alignments, the page read back and
its check compared, then the reply. The others (CF with subcodes 00, 02, 03 and 20-23, CE with
00 and 20) stop the run and name themselves. `qa/packs/v2r1-install-b10.pack` and
`qa/packs/v2r3-install-b10.pack` are the install ([testing.md](testing.md)).

**OS/400 V3R2 on one.** V3R2 installs on it too, by V2's walk, from the V3R2 master tape. Two
things are V3's. Its load source holds the nucleus in two loads, the second compressed: the
card's own code expands it as it reads it for the IPL, and the processor's microcode stand-in
asks the card for both. And V3's first requests to the card come from an I/O manager with a
queue of its own, not from the task that takes what an I/O processor sends on its own. The
licensed internal code keeps a table of its I/O queues (at one virtual address in V1, V2 and
V3: entries of a kind, a queue set and a queue, which a request block names by kind and set),
and a request the card sends on its own (its tape unit's volume statistics at an unload) goes
to the queue the table names for such requests in the set of the system's requests to the
card. The date and time fields of IPL Options come empty on this machine and the system asks
for them. `qa/packs/v3r2-install-b10.pack` is the install.

**What is different from the stand-in.**

* The card IPLs the machine: after its start-up (some seconds), its program tests the processor, then loads and starts the system. The SRCs the
  panel shows before the system runs are the card's own, the start-up's progress among them.
* The panel is the card's: the keylock is turned and Power On pressed at the panel as the
  panel takes them, and the IPL type `boot --ipl` asks for is put into the panel's storage
  where its function 02 would leave it. The type the front panel shows is the one the card's
  panel holds: the system writes the next IPL's type there and reads it from there.
* The panel outlives the system's power. At the system's power-off the card tells its panel,
  which switches the power off itself; the panel is kept while the machine stands by, and the
  next power-on's card goes on with it. The two bytes its battery keeps, the IPL type among
  them, are kept beside the disks (`storage/panel-2507.mem`), so a new run starts with the type
  the last one left. A power-off asked of the emulator's panel, not of the system, leaves the
  card's panel as it was: it starts again at the next power-on.
* The card has a clock of its own, run up to the machine's time whenever the machine looks at
  it. `[mfiop] rate` (default 4) is the card's seconds per second of the machine's time; its
  real-time clock keeps the machine's time whatever the rate.
* The card's nonvolatile storage is kept beside the disks, as the card's code stores it.
* An empty tape unit is a unit with no cartridge: it answers the card's code not ready, after
  its report of the power-on or of a reset of the bus.  A cartridge the system unloads stays
  seated, the unit not ready, until the system loads it again or the operator changes the
  cartridge (`solstice media DIR --tape load FILE`); a rewind does not ready it.  A tape image's
  two closing tape marks are one on the cartridge.  A check condition carries the drive's own
  code in sense byte 13 as well as the sense key: a block of another length than asked (0x0F),
  a tape mark (0x0B), not ready (0x12), the end of the recorded data (0x15) and a unit
  attention (0x1C).  OS/400 V2's card code classifies by that byte; V1R1's by the key.
* While the system sets the card's real-time clock (OS/400 V2 does at the IPL and at the
  power-down; V1R1 never does) the card runs at rate 1 whatever `[mfiop] rate` says: its code
  times a delay loop against that clock and takes the clock for failed if the loop ends first.

**What you see.** The card's lines in the trace begin `2507|`: the operator's panel actions,
cartridge changes, a count of the system's requests by connection and command, and a stop the
card's code asks for with where its processor stood.

**What it does not do yet.**

* A snapshot does not hold the card: a run on the card's own code does not resume.
* The communications adapter cards the 2507 carries are modelled in the crate
  (`adapter6152.rs`) but are not put in the machine: the card has no line.
* What the card's code asks of the model that the model has no answer to stops the run by
  name (`not yet on the card's own code: ...`), never silently.
* The ROM's stand-in performs none of the ROM's tests: it waits their time and leaves the card
  as they leave it. It has the ROM's services a V1R1 install and IPL use and the bus functions
  a V2R1 or V2R3 install sends; a declared adapter card or another release may ask for one it
  does not have.
* The card's speed and the pace of its devices are chosen, not measured.

## The twinax workstation controller

The twinax workstation controller is an optional card: a 2661 that runs its own code. The
workstation function of the MFIOP answers the system's 5250 data stream itself. This card does
not. At the IPL the system loads the controller's own code into it (load A0300000). That code
then drives each display over the twinax cable, frame by frame, as the controller of a real
9402 does. The card is an 80286 in real mode and the hardware around it on the board: the bus
mailbox, the twinax line device, the DMA mover and a timer.

On a 9404 B10 the card is a 6140, the B10's own workstation controller. Its board names itself
6140, model 1 (the word at F000:7200 of the board's identity store, which the code reports
beside the type), and it answers "not loaded" until its code runs: OS/400 V1 loads only a card
that says so, and opens no connection to a workstation controller that names itself 2661. V1
loads its own build of the same code, of 1988. At card position 2 the card's display 2.0.0 is the
console: an install, a manual IPL (IPL Options) and a normal one reach it. At another position
V1's automatic configuration creates the controller and display descriptions for the card's
display (CTL02, DSP02). With the model word left zero the code says model 000, and V1 then makes
no controller description: an install ends in B900 33F8 and a manual IPL never shows IPL Options.

```mermaid
flowchart TB
    BUS[bus 0] --- CARD[2661, card position C<br/>the controller's own code on an 80286]
    CARD --- LINE[twinax line device]
    LINE --- D0[display C.0.0]
    LINE --- D1[display C.0.1 ...]
    D0 --- T0[terminal, telnet]
    D1 --- T1[terminal, telnet]
```

### What it does for the guest

| the guest sends | the card answers |
|---|---|
| a direct select to its card position | its immediate status, and the bus-unit address the guest writes it |
| the IPL messages | its board's answers: it names its load, and takes the load's pages |
| everything after the load | the controller's code answers: the bus transport, the IPCF connections, the 5250 data stream |

The board ROM is not part of the emulation: the card answers the IPL exchange and the ROM's
services for it. The code runs on a clock of its own, as the 2617's does: 2,000,000 instructions
for each second of the machine's time, the system processor busy or waiting, with a timer tick
every 50 ms of the card's time, 100,000 of its instructions. The board's line device polls
the stations the code has armed on its own, a pass every millisecond of the card's time, apart
from the timer: a station answers a poll within some tens of microseconds on the cable, and the
5250 attachment information asks that a station be polled at least 40 times in any 2 seconds.
100,000 instructions a tick is the count measured long
enough for the code to count an idle card as idle and for a station it has dropped to start
over (the board's clock is not known). A message from the system reaches the code no earlier than the card's time it was sent
at; one that finds the board's three inbound slots full waits for the code to free one, in the
order sent, and a message that has waited a second of the card's time stops the run.

The displays model the stations at the cable: the frames the controller sends, the station's
regeneration buffer, its cursor and indicators, its poll answers and its keyboard's scan codes.
A 3179 model 2, a color display, is declared by default: it answers as a 5292 model 1, and draws
the field attributes in seven colors (green, white, red, turquoise, yellow, pink and blue). The
other models are the 3196-A1, the 3180-2 and the 5251-11, which draw green, bright green,
underscore, reverse and blink. Declare one with `device = "3196-A1"` or
`--station 3.0.0=3196-A1:5270`.

**In the workstation function's place.** Declared at card position 2, the card takes the place
of the MFIOP's workstation function, and its display 2.0.0 is the system console. The machine
then declares no `[station]` and no `[printer]`.

**Beside the workstation function.** Declared at any of positions 3 to 15, the card is one more
workstation controller. The workstation function keeps the console. The system finds the card
at the IPL and configures its displays itself. Position 3 is the 2617 LAN IOP's when the machine
declares `[lan]`; with a LAN, put the 2661 in 4 to 15.

### How you use it

Declare the card and its displays with `init` or `config`. `--station C.P.A[=TYPE-MODEL]:PORT`
declares a display on the cable of the card at position C and declares the card where none is:

```bash
solstice init a02 --model A02 --station 3.0.0:5270 --station 3.0.1:5271 --keymap 3=pc
```

In the workstation function's place, take its devices out in the same command:

```bash
solstice init a02 --model A02 --remove-station 0.0 --station 2.0.0:5250
```

`--remove-station C.P.A` takes a display off, and the card with its last;
`--remove-work-station-controller C` takes the card out with its displays. The flags write these
tables in `chassis.toml`:

```toml
[twinax_controller."3"]      # a 2661 at card position 3
keymap = "pc"                # optional: "mac" (the default), "pc", or a keymap file

[twinax_station."3.0.0"]     # card 3, cable port 0, station address 0
port = 5270                  # its terminal listener

[twinax_station."3.0.1"]
device = "3196-A1"
port = 5271
```

Each display listens on its own TCP port for a plain terminal, not a TN5250 client: `telnet
127.0.0.1 5270`. The controller's code edits the fields, so the terminal only shows the screen
and sends the keyboard's keys. The screen is drawn green on black. Below it, under a thin rule,
the status line shows the display's indicators: ■ System Available (lit while the controller
keeps addressing the display, at least every 200 ms), ✕ Input Inhibited, ✉ Message Waiting, and
Insert or Shift in words; the cursor's row/column is at the right. The last row is a key bar
for the 5250 keys a terminal lacks (Attn, Sys Req, Reset, Field Exit as `Fld↵`, Field+,
Field-, F13 to F24), clickable with the mouse. The terminal needs 27 rows for a 24 x 80
screen.

The keymap names the host keys for the 5250 keys. With `mac`, the 5250 keys a laptop lacks are
on Option (or Esc, then the key): Option-Return is Field Exit, Option-r Reset, Esc Esc Attn.
With `pc` they are on Alt. The keys of either keymap are listed in
`crates/solstice-system/keymaps/`. Hold Shift (on most Linux terminals) or Option (iTerm2), or turn off the
terminal's mouse reporting, to select text while the key bar is active.

`solstice twinax-station` serves one display on a terminal without a machine, to try a keymap.

A display can also be another emulator's, on the terminal's own firmware: `link = "twinax"`
([A display another program runs](configuration.md#a-display-another-program-runs)).

| where | what you see |
|---|---|
| declaration | `[twinax_controller."C"]`, `[twinax_station."C.P.A"]`; `init`/`config` `--station C.P.A`, `--keymap C=...` |
| log | `2661\|` lines: the card's messages, the line device's blocks, and the first display's screen as it changes.  The line device's poll lines (`2661\| step N line: block ... station ... mode ... status ...: ring status poll 30: 00 10`) come many a second when a station answers every poll alike, a printer's status among them; `[log] twinax_trace` (`--twinax-trace`) governs them:<br><br>`[log]`<br>`twinax_trace = "quiet"`<br><br>`quiet`, the default, writes the first 8 of each kind and after them every poll line whose station answers otherwise than it did last time (a printer that goes not ready, and ready again), and counts the rest at the end of the run; `silent` writes none, `verbose` every one.  The card's frames, reads and writes, its messages, and every other card's lines are written whatever the setting. `TWINAX\|` lines name each display's listener.  In the operator log (and not among the run's events, which do not depend on the host's pace), a `TWINAX` line tells of a station the card's code has polled and then left unpolled for more than 270 ms of the machine's time (the attachment's bound), once a gap, and again when the station is polled. |

### What it does not do yet

* One card per machine.
* A load page the system sends past the load's 480 pages is refused and logged, and nothing is
  written; the system is sent no error status for it, because the board ROM's code for that
  answer is not known.
* No twinax printers on the card.
* The station's Alt key with a letter, and Shift with an arrow key, have no host key in the
  keymaps that ship.

### Where the code lives

`solstice-machine-impi`, module `twinax_card`; `solstice-wsc`, the board and its line device;
`solstice-cpu-x86`, the 80286; `solstice-devices`, module `twinax_station`;
`solstice-system`, modules `twinax_controller` (the declaration) and `rawterm` (the terminal).

## The IML hand-over

The IML hand-over is what main store holds before the first IMPI instruction runs. IML, the
initial microcode load, is the set of loads the service processor places in main store before
that instruction. On the real machine the service processor loads the horizontal microcode and
the first part of the licensed internal code. The microcode then builds its own tables before it
dispatches the first task. Solstice has no horizontal microcode
([The horizontal microcode](#the-horizontal-microcode)). The processor stands in for it, and the
hand-over places what both would have left.

### What it does for the guest

Three loads go into main store. For an IPL of type D they are read from the first file of the
install tape. For an IPL of type A or B they are read from the IPL directory of the load-source
disk. On the disk the second part of the nucleus is compressed, and the hand-over expands it. An
IPL of type B takes the B side of the directory. A disk with no IPL directory on it stops the
boot, and the boot says so.

| load | real address | what |
|---|---|---|
| `80700810` | `0` | the control address table page |
| `80700820` | `0x10000` | 64 KB of overlay area, zero |
| `80700800` | `0x60000` | the nucleus of the licensed internal code, pre-paged |

Around the loads the hand-over writes what the guest reads before it writes.

* The main-storage vital product data at real `0x1A00`, in 64 KB blocks.
* The fields of the control address table for the primary directory, the bad page table, the
  overlay length and the bus units present.
* The system vital product data, with the model, the processor feature and the control-store
  load id.
* The model table the guest looks the model up in, when the tape carries one.
* In the storage of the service processor, the I/O configuration word and the IPL parameters.
  They name the MFIOP as the load-source IOP, card type 2642, which makes the machine a 9402.

The primary directory sits at `0x100000` on a tape IPL and at `0x120000` on a disk IPL. Both are
above the storage the run-time licensed internal code reserves for itself. The hash table starts
empty in the overlay area. It has about one entry for every four frames: 8,192 up to 16 MB, then
more with main store, up to 65,536 from 128 MB. The spare message area follows it, and MCA+08
gives the overlay area's length to cover both: 64 KB up to 16 MB, 288 KB from 128 MB. The
licensed internal code pages nothing into that length.

### How you use it

| where | what you see |
|---|---|
| declaration | `--main-store` sizes the vital product data and the primary directory. `[machine] model` and `feature` go into the system vital product data. |
| commands | `boot --ipl D --tape TAP` places the loads from the tape. `boot --ipl A`, `--ipl B` place them from the disk. |
| log | `IML\|` lines in the run's configuration banner: the file read, each load, its address and its size. |
| files | None. The loads are read from the cartridge or the DASD image at every IPL. |

### What it does not do yet

* The values the loads do not provide are the emulator's own. They are chosen so that the
  guest's checks pass. No real machine's values are read.

### Where the code lives

`solstice-machine-impi`, module `handover`: `Contract`, `Bundle`, `SystemVpd` and `ModelTable`.
`solstice-environment` places them (`cisc::CiscPlacement`). `solstice-media` reads the tape and
the disk directory (`v3r2`, `lz1`).

## The IMPI processor

The IMPI processor is the system processor of the CISC AS/400 as solstice runs it. On the real
machine the horizontal microcode gave the licensed internal code the task dispatcher, the
queues, the supervisor linkage, the timers and address translation beside the instruction set.
Solstice's processor is both layers in one ([The horizontal microcode](#the-horizontal-microcode)
says what is known of the microcode). It is the crate `solstice-cpu-impi`, and its front
page describes it: registers, decoder, disassembler, how you use it, what it does not do yet,
and every instruction family ([solstice-cpu-impi](../crates/solstice-cpu-impi/src/lib.rs)).

## The horizontal microcode

The horizontal layer of the licensed internal code, HLIC, is the microcode of the real system
processor. It executes each IMPI instruction, and it gives the licensed internal code the task
dispatcher, the queues, the supervisor linkage, the timers and address translation. Solstice does
not run it: the IMPI processor stands in for it. What is known of it matters where SC21-9037 does
not describe an instruction, as for the AS/400 additions.

### Where it comes from

The service processor loads it at IML from QFILEIML, the IML file of the install tape and of the
load source. Two units there hold functional microcode for the system processor:

| unit | size | what |
|---|---|---|
| `80840400` | 16,092 code words of 32,768 | the functional microcode |
| `80830400` | 7,644 code words of 8,192 | a second functional image with the same layout. It hands five sub-operations that `80840400` executes to the licensed internal code: `71 e3`, `e4`, `e5` and `A1 eB`, `eC` |

The other units of the family are processor diagnostics. Which processor model each functional
image serves is not known. The IML hand-over places neither.

### What it shows

* **Which instructions the processor executes.** Each IMPI instruction enters the microcode at a
  fixed control-store address: a primary opcode by its opcode, an extended group through a table
  of sixteen entries, and group `81` through a dispatch of the microcode's own. An instruction
  whose handler goes straight to the implicit supervisor linkage is not executed by the
  processor: the licensed internal code's SVL table entry for its opcode runs it (SC21 p.6-2).
  These are the conversions between decimal and floating point, the conversions between short and
  long floating point, SSCA, PPR, MPL and DPL, the explicit SVLs, and each group's undefined
  sub-operations (`5A e7`-`eF`, and probably `81 e8`-`eF`). Every other instruction, the AS/400
  additions the V3R2 licensed internal code uses among them, has a handler.
* **How an instruction sets the condition code.** The word that ends a simple instruction's
  handler carries the CC mode the hardware applies to its result:

  | mode | the CC | for example |
  |---|---|---|
  | `0` | unchanged | the loads and stores (LH, `0C08`) |
  | `2` | logical: zero, and the carry | ALBR (`0880`), NBI (`0CC0`) |
  | `4` | logical compare | CLBR (`0884`), CLBI (`0CC8`) |
  | `6` | arithmetic: the sign | AHR (`0900`), AH (`1C00`), CH (`1C04`) |
  | `8`, `A`, `C`, `E` | the constant CC 0, 1, 2, 3 | the ends of the compare and test-under-mask paths |

  Modes `2`, `4` and `6` are read from the handlers of instructions SC21-9037 describes. The
  constant modes are read from the end words that close the branches of the longer handlers;
  one storage-to-storage compare ends in `A` on one outcome and `C` on the other. The handlers
  whose CC is not a single ALU result (TR, TRT, SCAN, CLCL, MVCL, the decimal arithmetic, HVVA
  and others) load it themselves. The CC is held as one bit of four, `08` for CC 0 to `01` for
  CC 3, as `80 eA` hands it to the program. The same field means a branch condition on a branch
  word, so the mode is read only from the word that ends an instruction.
* **Overflow.** AHR, AHRI, AHI and AH (`0900`, `0A80`, `0D00`, `1C00`) are each one word: a
  halfword add in the arithmetic mode, ending the instruction. SH (`1C02`) is the same with a
  subtract. The four adds' words differ by their operands and by where the result goes, but they
  share the ALU function, the arithmetic CC mode and the end of the instruction, and the CC is
  set from those. So they cannot differ in the CC they set, on an overflow or not. The microcode
  raises a program exception through a table of stubs, one per exception code (below). There is no stub for
  binary overflow (`20`) or decimal overflow (`24`), and no word in the image loads either code.
  If the processor raises them, the hardware does, and the microcode does not show it.
* **What an AS/400 addition does, where its handler shows it.**

| form | what the handler does | entry |
|---|---|---|
| `5A e6` | takes a byte interlock. The operand byte's top three bits are compared with `40`, `A0` and `C0`. Bit `04` clear: it is set and the byte stored. Bit `04` set: program exception `02` | `1ACC` |
| `80 eA` | byte register r1 gets the condition code as one bit of four, `08` for CC 0 to `01` for CC 3. One microword: no storage access, the CC unchanged | `1C14` |
| `6D eE` | fetches the TDE and stores the word of register r1 in it, or not, by bit `04` of its first byte | `1B5C` |
| `6D eF` | a counter receive by the storage-engine operation RECC uses, with byte 1 passed on as RECC passes its modifier. One exit sets CC 0 | `1B5E` |
| `71 e5` | loads a pointer from storage into B(r1), with the checks of the pointer instructions (exceptions `18` and `02`) | `1B8A` |
| `79 eE` | the task's state halfword at TDE+92 (`0080` system state, `0001` user state). It tests the operand's low byte and a processor latch that follows bit `80` of the state last stored. On one outcome of the operand it ends without the store, with CC 1 when the latch is set and CC 0 when it is clear; otherwise it stores the halfword. The licensed internal code issues the operands `0080`, `0001` and `0000`, and branches on the CC after `0000`. Solstice reads a zero low byte as the test and stores any other operand; an operand outside those three follows that reading untested. The latch is the current task's: solstice reads it from the task's own halfword. SVX restores no TDE field (SC21-9037-03 p.10-402), and OS/400 V1R1 keeps a lock count in that halfword | `1BFC` |
| `79 eB`, `79 eC` | one mechanism. `eC` tests bit `20` of its operand, with a specification exception on one outcome, and then runs the code of `eB` | `1BF6`, `1BF8` |

Entries are control-store addresses in `80840400`.

### What it does not show

* **The storage engine's work.** A send or a receive on a counter or a queue is one engine
  operation. Its effect, including any holder it records, is not in the microcode.
* **Most branch conditions.** What each branch condition of a microword tests is known for only a
  few. Where the table above names an outcome, it rests on one that is known.
* **The hardware-lock field.** Each microword carries one. Its values group by the object an
  instruction serializes on (compare and swap, task dispatching, messages, the primary
  directory), but its encoding is not known.
* **What the hardware does around a handler.** The instruction unit fetches each instruction,
  sizes it and dispatches it. The register operands and the storage operand are in latches
  before the first microword runs, and the result goes back to the instruction's register
  without a microword. About a hundred instructions have a handler of one word: the register
  and immediate ALU forms, the simple loads and stores, and BC and BU, which are one no-operation
  word. LM, STM, SLA and SRA repeat one word under a hardware count. For these the handler shows
  the ALU function, the width and the CC mode, and nothing of the operand fetch, the branch
  condition or the count.
* **How the page-directory instructions scale their operands.** The handlers of LPDEA, LPDEAR,
  CNPDEI, LPRAR, LRA and LRAP add or shift views of an operand register whose scale the hardware
  supplies, and LPRAR's shift count is a loop count that the microcode does not show. So the
  microcode shows neither whether a frame operand is a frame index or a real address, nor the unit
  of `51 eF`'s immediate. The processor's forms for these come from the licensed internal code's
  use.
* **Group `81`'s sub-operations.** Its primary entry dispatches into one-word slots of its own,
  but which slot serves which sub-operation is not known.
* **The per-opcode tables.** The units `80840401` and `80830401` each hold 512 entries of an
  opcode, a sub-operation and a value. Their values follow the instruction type (the compares
  and floating point, the word and halfword arithmetic, the byte operations, the branches), so
  they are probably format or length data for the hardware decoder. They are not entry
  addresses, and they do not mark the undefined opcodes.

### Finding a handler

A control-store address is a word number in the unit's image. The unit is stored compressed in
QFILEIML; once expanded, each control word takes 8 bytes, so address `n` is the 8 bytes at
offset `8n`. The decoder that turns an instruction into its entry address is hardware and is not
in the image. The rule below is read from the handlers, and checked by content on the
instructions SC21-9037 describes.

* **A primary opcode** `op` enters at `0800 | (op >> 3) << 6 | (op & 7) << 1`. Each 64-word page
  from `0800` to `0FC0` serves eight opcodes at its even offsets.
* **An extended group** `op`, sub-operation `n`, enters at `1800 + 80 * (op >> 4) + 20 * k + 2n`.
  The opcode's high nibble picks a 128-word block, and `k` one of its four 32-word tables:

  | k | groups |
  |---|---|
  | 0 | `51`, `71`, `80`, `91`, `A1` |
  | 1 | `83` |
  | 2 | `0D`, `5A`, `6D`, `78`, `AE`, `BE`, `CE` |
  | 3 | `0E`, `79` |

  All fifteen fit one rule: `k` is 0 for a low nibble 0-7 and 2 for 8-F, or the next table when
  that one is taken in the block. `5A e6`, for example, enters at
  `1800 + 280 + 40 + C = 1ACC`.
* **Group `81`** has no table. Its primary entry, `0C02`, dispatches on the sub-operation itself.
* **The implicit supervisor linkage** is the handler at `2A10` (`1350` in `80830400`). An
  instruction whose entry branches straight there is handed to the licensed internal code.
* **A program exception** is raised through the stubs at `3804`-`3827`. Each loads one
  exception code, SC21-9037's, and joins the common presentation code at `3808`. The code
  in a handler's path to a stub is the exception it raises: `3804` invalid descriptor (`02`),
  `3806` specification (`18`), `3814` effective-address overflow (`1C`), `3815` binary divide
  (`22`), `381D` verify (`34`), `3823` length conformance (`3C`), and others.

The odd words of each table, and the space around them, hold ordinary code. A word that holds the
image's filler value is unused.

### How the code cites it

The processor's code cites a handler by unit and control-store address, "HLIC 80840400 1ACC"
(references.md).

## Running one

The machine is run with the usual commands ([The commands](running.md#the-commands)).

```sh
solstice boot a02 --ipl D --keyswitch M --tape os400_v3r2master.tap --no-panel   # the V3R2 master tape
solstice panel a02 cpfunction 24                     # function 24 (install the licensed internal code), at A600 6001
solstice boot a02 --ipl A --keyswitch M --no-panel   # an installed disk unit
```

| command | what it does |
|---|---|
| `boot --ipl D --tape TAP` | An IPL from the tape in the tape unit. It installs the licensed internal code. |
| `boot --ipl A`, `--ipl B` | An IPL from the licensed internal code on the load-source disk. No tape is needed. |
| `boot --ipl C` | Refused. The CISC machine performs IPL types A, B and D. |
| `panel DIR cpfunction N` | Selects control-panel function N and presses Enter. Refused when the system has not enabled N. |
| `panel DIR keylock N`, `ipl-type A`, `power on`, `power off` | The control panel: the keylock, the IPL type, the processor's power. |
| `panel DIR key select-up`, `select-down`, `enter`, `delayed-off` | One key of the panel, pressed once. A 9404 B10 whose 2507 runs its own code only. |
| `media DIR --tape load TAP`, `--tape eject` | Changes the cartridge while the machine runs. |
| `plugin DIR`, `pluginpanel DIR` | Power applied, no IPL. The machine stands by until `power on`. |
| `snapshot DIR` | Saves the running machine's state between two instructions. |
| `report PACKAGE tasks` | Lists every task of a snapshot and what it waits on, without a machine. |
| `report PACKAGE COMMAND ...` | Answers one of the debugger's inspect commands over a snapshot, without a machine: `i`, `bt`, `x`, `dis`, `ring`, `tde`, `pd`, `where`, `find`; `help` lists them ([The CISC machine's debugger](debugger.md#the-cisc-machines-debugger)). |
| `init NEW --from PACKAGE`, `boot NEW --resume` | Runs on from a snapshot. |
| `dis --impi` | Disassembles IMPI with the processor's own decoder. |

### The install

An install is three IPLs. The install procedure itself is IBM's; solstice runs the machine it
runs on.

1. The type D IPL installs the licensed internal code from the tape. On the A02 it asks for one
   control-panel function, 24 at `A600 6001`.
2. At the end of that install the system asks the service processor for an IPL. The run starts
   the next IPL from the load-source disk by itself, in the same run. The IPL uses the IPL
   parameters the system left for it. That IPL installs the operating system.
3. An IPL of type A afterwards brings the installed system to its sign-on display.

### Power

Under `boot` the system's power-off ends the run. Under `plugin` the power-off returns the
machine to standby, and the next `power on` IPLs again. Each power-on is a fresh IPL: a new
processor and main store over the same disk unit. The service processor is not new. It keeps its
storage across the power-off. Each IPL writes its own parameters over what the last one left
there.

The control panel's function 03 and `power off` act on a running machine too. Function 03 stops
the processor where it stands and starts an IPL of the type the panel holds. `power off` removes
the processor's power where it stands. Neither performs a shutdown, as neither does on the real
panel.

### The console and the reports

Connect your TN5250 client to the console's port. The client's terminal type must be the one the
declared display has, `IBM-3477-FC` for a 3477-FC. Otherwise the listener refuses it
([The console client](running.md#the-console-client)).

A boot reports what a RISC boot reports. An SRC the system shows reaches the front panel and the
session's `events.jsonl`. The bus's narration goes to the trace. With `--log-level verbose` the
processor's own narration goes there too. A stop writes the IMPI stop dump. The dump holds the
registers, the last instructions retired, the code at the instruction address and the storage
the base registers address. An instruction form the processor does not implement stops the run
and names the instruction.

## Where it answers otherwise than the RISC machine

This appendix is for contributors. The service processor and the MFIOP are the devices of the
RISC machine behind a CISC face. Where the licensed internal code accepts only another answer
than those devices give, the machine gives that answer. Every run's banner lists each such answer
on a `BRIDGE| not RISC:` line. Each is counted when it is given.

| the request | the RISC device answers | this machine answers |
|---|---|---|
| the panel status, function `0x48` | one acknowledgement word with the keylock and the IPL type | byte 4 `F2`, byte 5 the keylock, bytes 6 and 7 zero |
| a service processor function the shared device declines | declined | acknowledged with return code 0 and no data |
| an IPCF open | the RISC selectors: `0005/0005` the IOP, `0004/0000` and `0008/0000` the storage units | `0002/0002` the IOP, `0005/0002` the tape, `0001/0001` the disk, and at run time `0010/0010` and `0008/0000`; each routed to the controller the RISC selector reaches |
| the IOP connection's request completing | status `01000000` | status 0 |
| the resource scan table's disk unit entries | no flag | bit `0x08` at the entry's byte `0x1C` of each |
| a tape read with the suppress modifier that comes up short | status `02000000`, code `0x05` | status `02808000`, code `0x05`, the residual count |
| a tape read that meets a tape mark | status `02000000`, code `0x83` | status `02808000`, code `0x83`, the residual count |
| the request id of an operation end | the request block's own id | the id in the operation block; the request block's id still goes to the controller |
| the disk's initialize command | completed after a hold of 1,500,000 steps | completed at once |
| a request message longer than its first page | no form for it | continued through `8800` descriptors at real addresses, gathered before the controller sees the request |
| an open of the workstation function's selector | no such selector | routed to the workstation controller |
| the `0C0A` station-up command's port | a zero-based index | one-based, made zero-based for the controller |
| Read VPD | the record alone | the record's length in the reply's first halfword |
| a tape request after a tape mark or the end of data | answered | held until the `0300` Continue, so the tape stays where the exception left it |
| the station id of an assigned station | in reply word 0 | at extended-reply bytes 6 to 9 |
| a request issued with `0D r,8` | no synchronous form | the issuing task waits in the instruction until the operation end, while the other ready tasks run. It stays on the prime TDQ, and the dispatcher passes over it: a DQTDE the licensed internal code issues meanwhile finds it and takes it off, and the end leaves it off. With task dispatching disabled the end is in the operation block before the instruction ends |

Some requests the RISC machine never makes. For those the shared device answers for both
machines:

* the IPL message `01`
* the disk's verify commands `1201` and `1281`
* the vital product data write `0x51`, in its three forms
* the panel function on and off, `0x14F` and `0x4F`
* the reference code display `0x4A`
