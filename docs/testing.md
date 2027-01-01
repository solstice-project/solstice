# Testing an install, unattended

`solstice-qa` runs a machine through a written procedure -- a **pack** -- at its console, with
nobody watching, and says whether each phase of it passed.  A pack for a release's install
takes a machine with blank disks from the install disc to the licensed internal code installed,
then to the operating system installed, then through a normal IPL; each phase ends with the
machine stopped or powered off the way the pack says, and its disk can be kept for the next.

The program is a TN5250 client at the machine's console and an operator of the `solstice`
program: it makes the machine (`solstice init`), boots it (`solstice boot`, no window), changes
its media (`solstice media`), sets its panel (`solstice panel`), and reads what every run
writes: the screens, the events, and the exit status, which names the class the run stopped in
([running.md](running.md)).  It decides nothing by itself beyond what the pack says, and
anything the pack does not expect ends the phase as a failure with the screen kept.

## Running a pack

```sh
(cd crates && cargo build --release -p solstice -p solstice-qa)
crates/target/release/solstice-qa check my.pack
crates/target/release/solstice-qa run my.pack --media https://example.com/media
```

| option | |
|---|---|
| `--media ROOT` | where the pack's media are: a directory or a URL; each medium is named relative to it |
| `--solstice BIN` | the `solstice` program (default: the one beside `solstice-qa`, else on `PATH`) |
| `--results DIR` | where runs go (default `qa-results`) |
| `--phases N,N...` | run these phases only |
| `--from DIR` | where a phase that starts from a kept disk finds it: an earlier run's `kept/` (made with `--keep`), or a directory holding an installed system kept under the name the phase's `from` says |
| `--isolate` | give the run a network of its own -- a user and network namespace made by bubblewrap (`bwrap`, no privilege), with only a loopback -- so the ports a pack names never meet another program's; the media are fetched into the cache first, outside, since nothing inside reaches the network, and the run prints the `nsenter` command that attaches a client from the host |
| `--repeat N` | run the pack N times, each in its own directory, and tally them: `RESULTS/repeat-<release>-<date and time>.txt` names each failure |
| `--keep` | keep the run's machine directory and its kept disks when it is done.  Without it they are removed, pass or fail -- a machine directory is gigabytes and runs are many -- and the run's record stays: the report, the summary, the transcripts, the logs.  A later `--from` needs a run made with `--keep` |

### The hosts a pack runs on

A pack run needs a Unix host.

| host | |
|---|---|
| **Linux** | everything, `--isolate` among it.  The packs are written and run here |
| **FreeBSD** | Run one pack at a time.  `--isolate` is unavailable because bubblewrap requires Linux.  Pack runs on FreeBSD have not been measured. |
| **macOS** | one run at a time.  There is no `bwrap`, so `--isolate` is not available; the stop a pack's step and Ctrl-C send is a signal, and the shared media cache is a link, which macOS has.  Measured: the V4R4, V4R5 and V5R2 (810, hardware environment) install packs pass on an aarch64 Mac |
| **Windows** | pack runs are not supported.  `--isolate` has no equivalent a user can make, a run is stopped through a process group `solstice-qa` does not yet make, and the media cache is a link that needs Developer Mode.  The machine itself runs there; only the runner does not |
| **AIX, IBM i (PASE)** | the program runs and installs, but a pack run there is subject to the toolchain's caveats (see the README); it has not been measured |

Where `--isolate` is not available, two runs at once want the same ports whenever a pack gives
a station one of its own, so `--repeat`, and `solstice-soak --jobs` above 1, are Linux's.

As it runs, the program says what it does, each line stamped with the host's date and time
(`[2026-10-08T17:34:10] phase 1: ...`): each step reached (when, at what instruction count,
and both since the step before), each rule that answers a screen, each key sent with what was
typed for it (a hidden field masked), each panel setting and media change, and each
expectation with what it found.

The exit status is 0 when every phase passed, 1 when one failed, 2 when the pack or the
arguments are refused.  A phase that fails on its path ends the run, and the phases after it
are not run; one that fails only on its expectations goes on, and so do they
([Expectations](#expectations)).

Ctrl-C (SIGINT, or SIGTERM) ends a run the way a run ends: the phase under way fails as
INTERRUPTED, the machine is stopped, its logs are filed in the phase's directory, the report is
written (the phases after it NOT RUN), and the machine directory goes unless `--keep`.  No run
after it begins (`--repeat`).  Under `--isolate` the program outside waits for the run inside to
end so.

A run's directory, `RESULTS/<release>-<date and time>/`, holds:

| | |
|---|---|
| `report.html` | the phases, each step and when it came (wall time and instruction count, and both since the step before), the rules that answered screens, the expectations and what they found, the SRCs, the run's stop in its own words (the text of its STOP record), each failure with its screen |
| `summary.json`, `junit.xml` | the same, for programs |
| `phase-N/console.txt` | every screen the operator was shown and every key it sent (a value typed in a nondisplay field is masked) |
| `phase-N/operator.log`, `events.jsonl`, `trace.log`, `boot.out` | the run's own logs (from its session, `machine/sessions/<stamp>/`) and the program's output |
| `machine/` | the machine directory (removed when the run is done, unless `--keep`) |
| `kept/NAME/` | a disk a phase kept: the machine's declaration, its `storage/` (the DASD images, the service processor's store) and its `printers/` (likewise) |

Each run adds a line to `RESULTS/history.jsonl`.  The media a machine fetches are cached in
`RESULTS/cache`, shared by every run there, so a second run fetches nothing.

## Many runs: `solstice-soak`

`solstice-soak` runs a pack many times and reports what the runs did: how often each phase
passed, which failures looked alike and in which runs, and for each step how long it took to
come -- wall seconds since the phase's boot, seconds since the step before it, and the
instructions the machine had run (where every run reached a step at the same instruction, the
report says so).

```sh
crates/target/release/solstice-soak run my.pack --runs 40 --media https://example.com/media
crates/target/release/solstice-soak run my.pack --runs 40 --jobs 4 --isolate --media ...
crates/target/release/solstice-soak run my.pack --runs 50 --jobs 10 --isolate --phases 3 --from qa-results/EXAMPLE/kept --media ...
crates/target/release/solstice-soak report qa-results/EXAMPLE-* --out qa-results/stats
```

`run` starts `solstice-qa run` (the one beside it) `--runs` times, `--jobs` at once (default
1), each run in its own directory under `--results`; `--media`, `--phases`, `--from`, `--solstice`,
`--isolate` and `--keep` are handed on.  With `--from`, a phase that starts from a kept disk (`from NAME`)
starts every run from its own fresh copy of it, so one installed machine can be IPLed many times
without installing it again; the disk must be there before the first run starts, or no run
starts.  The packs here keep phase 2's disk as `os` but carry their phase 3 on in the run phase 2
left standing (`boot continue`); a pack for many IPLs of one disk starts that phase with `from os`
and `boot plugin` in its place (its `step ipl` then counts from 1: the run is new), and is run as `--phases 3 --from qa-results/<a run made with
--keep>/kept`.  The media are fetched once, first.  Runs side by side need
`--isolate` when the pack gives a station a port of its own.  In
`RESULTS/soak-<release>-<date and time>/` it keeps each run's output, `runs.txt` (a line per run)
and `stats.txt`, `stats.json`, `stats.html`, written again after every run, so a soak stopped
early still has its statistics.  A run keeps its logs and reports, not its disks, pass or fail
(`--keep` keeps them).  Ctrl-C starts no more runs: the runs going end as an interrupted run
ends (below), and the statistics are written over the runs that ended.  `report` gives the same statistics over runs made before: run
directories, or directories holding them.  The exit status is 0 when every run passed, 1 when
one failed, 2 when refused.

## What makes a phase pass

A phase passes when each of its steps' screens came within the step's budget and the run ended
as the pack's `end` line says.  It fails, naming the pack line, when:

| failure | |
|---|---|
| UNEXPECTED SCREEN | a screen wants input (a read is armed) that is no step's goal, no rule's and no `wait`'s, and stands unchanged for the pack's grace |
| TIMEOUT | a step's screen, or the run's end, did not come within its budget |
| LOOP | a rule answered more than 50 screens in one step |
| STALL | no new screen and no new event from the machine for the phase's stall |
| STOPPED | the run ended in another class than the pack says, or in another stop (a machine check where the pack says the system powers the machine off), or while a step was still waited for; the failure gives the stop's text |
| EVENT | an SRC or an IPL a `fail` line names |
| ACTION FAILED | an action could not be done (no such field, a medium that did not load) |
| FAILED BY THE PACK | the pack's own `fail` action |

A screen is answered once.  The system often re-arms the screen it was just answered on before
the answer takes effect, unchanged or with a message on its last row; the same screen re-armed
within 10 s is not answered again.

## The pack language

The operator works at the console, station 0.0: the one the `machine` line declares with
`--station 0.0=TYPE-MODEL:PORT` -- it announces that station's terminal type and attaches to that
port -- or, where the line declares none, a station of the default type on a free port.  The
other stations and printers the line declares are the machine's: they listen for your own
clients, and the operator does not use them.

One statement per line; `#` begins a comment outside quotes; `;` separates actions on one line;
indentation is for the reader.  Texts are double-quoted, with `\"` and `\\`.  An example, with
made-up screens:

```
release EXAMPLE
media   disc1 = "release dir/first.iso.bz2"
media   disc2 = "release dir/second.iso.bz2"
machine --serial 10-12345 --unique-id 0004AC012345 --station 0.0=3477-FC:2399
clock   wall
let     PW = env EXAMPLE_PASSWORD
grace   60s
on      "Messages" key enter


phase 1 "first"
  boot   D M disc1
  budget 90m
  wait   "in progress"
  step   "Choose a thing" 20m
    field 1 "2"; key enter
  step   "Password" 10m
    fill "Password" $PW; key enter
  step   "Done" 60m
    on "Are you sure" key f10
  end    stop OPERATOR
  keep   first

phase 2 "second"
  from   first
  boot   A M disc1
  step   "Insert the next disc"
    media load disc2; key enter
  step   title "Main" and not "Error"
    fill "command" "SHOW JOBS"; key enter
  step   "Jobs"
    expect time within 10s; sleep 30s; key f5
  step   "Jobs"
    expect time within 10s; key f3
  step   title "Main" and not "Error"
    fill "command" "POWER OFF"; key enter
  end    exit GUEST
```

Before the first phase:

| statement | |
|---|---|
| `release NAME` | what the pack is for; it names the run's directory |
| `media NAME = "LOCATION"` | a medium: relative to `--media`, or an absolute path, or a URL |
| `media NAME = built from MEDIUM` | a medium the runner builds from another before the run: the System/38's installation diskette, from the CPF distribution tape ([s38.md](s38.md)) |
| `media NAME = built blank-diskette FORMAT` | a System/38 diskette never initialized, every sector zeros, that the runner makes before the run as an ImageDisk file in that format (`1`, `2d-256`, `2d-512`, `2d-1k`; what `solstice media mk-blank-diskette` writes) |
| `media NAME = built text-tape aws\|tap`, `media NAME = built blank aws\|tap` | a medium the runner composes before the run, in that tape container (AWSTAPE or SIMH): a standard-labeled reel of three 80-byte text records (volume `SOLTXT`, file `TEXT`; what `solstice media mk-text-tape` writes), or an empty cartridge the guest's own writes fill |
| `media NAME = in machine "PATH"` | a file `solstice init` leaves in the machine's directory, at that path under it: a B10's stand-in model-unique LIC tape, `storage/model-unique-lic.tap`. It is each run's own machine's, so `media load NAME` takes it; it cannot be the disc a run starts with, a diskette, or a name on the machine line |
| `machine FLAGS...` | flags for `solstice init`: an identity, disk units, main store, stations, printers, the LAN port |
| `drives N`, `drives N 9332`, `drives N 9335`, `drives N 9335 UNITS`, `drives N 3370 UNITS`, `drives N 3370-2 UNITS` | a System/38's 62PC drives, 1 to 6, made new after `init` (drives 2-6 by their empty files); with `9332`, a new 9332 model 400 too (its two actuators' files), with `9335` a new 9335 model B01, or with `3370` a new 3370 model 1 (`3370-2` a model 2); with UNITS (1-16, a 3370's 1-8) that many of them, at OU C0 and C1, C2 and C3, and on (units 9-16 at E0-EF) |
| `clock instructions DATE` | the guest's clock counts instructions from that time of day, set on a fresh machine and on a disk a phase starts `from` alike; `clock wall` (and a pack with no clock line) keeps `init`'s, and leaves a `from` disk's clock as it is (the phase log says so when that is an instruction clock) |
| `let NAME = "TEXT"`, `let NAME = env VARIABLE` | a value actions type as `$NAME`; an `env` value missing from the environment refuses the run |
| `grace DURATION` | how long an unknown screen may want input (default 10s) |
| `on MATCHER ACTIONS`, `wait MATCHER` | a rule, or a screen to leave alone, for every phase: tried after the phase's own |
| `chassis TABLE KEY = VALUE` | a key of the machine's declaration ([configuration.md](configuration.md)), set after `init` on a fresh machine and on the disk a phase starts `from` (a kept disk or one `--from` holds): `chassis log keep_state_at_stop = true` keeps the machine's state at every stop |
| `display NAME C.P.A` | another display an operator types at: a name for it, and the display's place on the cable of a twinax controller that runs its own code (card position, port, address: `display d2 2.1.0`).  The console needs no line |

In a phase, before its first step:

| statement | |
|---|---|
| `phase N "TITLE"` | the phase; numbers go up |
| `from NAME` | start from the disk an earlier phase kept -- or, in a pack's first phase, one another pack kept under that name: the run names the directory holding it with `--from` |
| `boot IPL KEYLOCK [MEDIUM]` | IPL type `A`-`D`, keylock `M` or `N`, the disc in the drive (a tape image, `.tap` or `.aws`, goes to the tape unit).  A System/38 names its rotary switches instead, left then right in hex and `M` for the maintenance mode switch, and no keylock (its panel has none): `boot 20M`, `boot 52 tape` |
| `diskette PLACE MEDIUM`, `diskette PLACE out`, `diskette all out` | a System/38's diskette drive before the boot: copies of the medium in the machine, in the place PLACE -- a magazine, `M1` or `M2` (a directory of ImageDisk files on this host, as `solstice media --diskette load` takes it -- a medium named by URL is one file -- or one file for its slot 1), a magazine's slot, `M1.1`-`M2.10`, or an I/O slot, `S1`-`S3` (one file) -- so the system's writes go to the copies and stay for the next phase; that place emptied, or every place.  The copies are where `solstice media` takes them back: a magazine's in `storage/diskettes/M1/` (`M2/`), each named for its slot (`03-SLV1C.imd`), an I/O slot's in `storage/diskettes/S1/` (`S2/`, `S3/`), so a kept machine's magazine loads again with `solstice media DIR --diskette load M1 KEPT/storage/diskettes/M1`.  A phase that sets nothing boots with the drive as the phase before left it |
| `boot plugin [MEDIUM]` | power applied and no IPL (`solstice plugin`): the machine stands by, the disc in the drive, for the `start` actions |
| `boot continue` | no boot: carry on in the run the phase before it left going (`end continue`, or `end standby`) |
| `start ACTIONS` | done as the phase begins, before its first step, on a machine standing by: `panel keylock N; panel ipl-type A; panel power on`, `media load`, `sleep` -- what an operator does at the panel |
| `budget DURATION`, `stall DURATION` | the phase's whole time (default 2h); how long the machine may say nothing (default 15m) |
| `fail MATCHER` | an SRC this matches fails the phase |
| `on MATCHER ACTIONS` | a rule for the whole phase |
| `wait MATCHER` | a screen that arms a read and needs no answer (a progress screen) |

Then the steps, and the end:

| statement | |
|---|---|
| `step MATCHER [DURATION]` | wait for this screen, armed (or this SRC, or this IPL), then do the actions on the lines after it |
| `with NAME` | the lines after it are the part of the display `NAME` (a `display` line's): its own `on`, `wait` and `step` lines, done at that display's terminal by an operator of its own while the console's steps are done, every display at once.  `with console` goes back to the console's lines.  A display's part begins with the phase and ends with its last step; the machine's events, the media, the panel and the run's end are the console's.  What goes wrong in a display's part is a check of the phase that did not hold, named by the display; its screens are in `display-NAME.txt`.  A display's part has its own rules only: the pack's `on` and `wait` lines before the first phase, and the phase's `fail` lines, are the console's.  It types and reads; `media`, `panel` and `stop` are the console's part's, and a twinax keyboard has no PA keys.  Its input fields are the underscored runs the glass shows, counted as a person sees them: a field the system does not display (a password) is not counted, so `field N` numbers only the visible ones, and underscored text that is no field is counted as one -- `fill "LABEL"` or `at ROW COL` names a field without counting.  When the console's part goes wrong the displays' parts end with it; `await NAME` makes one part wait for another's end |
| `on MATCHER ACTIONS`, `wait MATCHER` | after a step: the step's own, tried before the phase's |
| `every DURATION ACTIONS` | after a step: done again each time that long has passed while the step's goal is waited for -- `key`, `sleep`, `panel` and `media` only: `every 3s key sysreq` presses the console's attention again and again |
| `end stop CLASS` | interrupt the run (SIGINT) after the last step; it must stop in this class |
| `end exit CLASS` | the run ends by itself in this class.  `end exit GUEST` is the system powering the machine off, and nothing else: a run that ends in a machine check, a program check, a termination or a halt -- the other stops of the GUEST class -- fails the phase, the stop's text in the failure |
| `end exit CLASS "TEXT"` | the run ends by itself in this class, and the text of its stop holds the text: `end exit GUEST "GUEST TERMINATED"` is the check stop a System/38 ends in before its CPF is installed |
| `end continue` | the phase ends with the run still going, and the next phase carries on in it |
| `end standby` | the system powers the machine off and the service processor returns to standby, the run going: the next phase carries on at the panel (`boot continue`, `start panel ... power on`), or, with none, the run is stopped |
| `keep NAME` | after a pass, keep the disk for a later phase (a machine standing by is quiet: its disk is kept before the run goes on).  NAME, here and in `from`, is one directory's name: a pack with a path there (a `/`, `\` or `:`, or `..`) is refused |

A phase that goes on into the next never stops the machine: the IPL the system asks for itself
when an install ends, say, runs on into the next phase as it does on a real machine, and a
power-down to standby leaves the machine plugged in for the next phase's power on.  A running
machine's disk cannot be copied, so a phase that ends `continue` keeps none, and running the
next phase alone means running this one too.  The console goes with the power: a phase that
carries on after standby attaches it again.  The run's logs are in the directory of the phase that booted it,
and the phases after it link to them; each phase has its own console transcript.

A System/38 console takes a key only on the screen that is up.  One that arrives as CPF takes its
screen down (a break message to QSYSOPR) is refused, and the run records it: a `CONSOLE` event,
`Key not taken`.  The runner sends that key again, with what was typed, when the screen it was typed
on is back; the message's screen in between is the pack's `on` rules' to answer.

Durations: `90s`, `10m`, `2h`, `1h30m`.  Classes: `CAP`, `OPERATOR`, `GUEST`, `EMULATOR`, `HANG`,
`UNCLASSIFIED` ([running.md](running.md)).

Matchers: `"text"` anywhere on the screen; `title "text"` in its first three rows; `row N
"text"`; `src "PATTERN"`, an SRC event, `*` and `?` matching any characters; `ipl N`, the
machine beginning the run's Nth IPL (an IPL the system asks for itself, after an install, is
IPL 2); `not MATCHER`; `MATCHER and MATCHER`; `shown MATCHER`, the screen as shown whether or
not it takes input -- for a step that watches a progress screen (a step's goal otherwise waits
for a screen that is armed for input).

Actions: `field N VALUE` (the Nth input field an operator can type in, in the format table's
order), `fill "label" VALUE` (the first input field after the label on its row, or else on a
later row), `at ROW COL VALUE` (the input field holding that position), `key NAME` (`enter`,
`f1`-`f24`, `help`, `clear`, `print`, `pageup`, `pagedown`, `rollup`, `rolldown`, `pa1`-`pa3`,
`sysreq`, `attn`), `media load NAME`, `media eject`, `media diskette PLACE NAME|out` (a
System/38's magazine, `M1` or `M2`, a magazine's slot, `M1.1`-`M2.10`, or I/O slot, `S1`-`S3`,
changed in the run, from copies the runner makes in the machine, where a `diskette` line puts
them: a magazine named by one file holds it alone, in its slot 1), `panel WORDS` (`solstice panel`'s),
`stop`, `sleep DURATION`, `await NAME` (wait until the part of the display `NAME` has done its steps, and fail if that part failed: `await d2` before the console powers the system down), `fail "why"`, `expect ...` (below).  A VALUE is a text or `$NAME`: a `let` of the pack's, or one every pack has -- the host's
clock as the action types it, two digits each: `$NOW_MONTH`, `$NOW_DAY`, `$NOW_YEAR` (no
century), `$NOW_HOUR`, `$NOW_MINUTE`, `$NOW_SECOND`, and the three together as one field,
`$NOW_DATE` (MM/DD/YY) and `$NOW_TIME` (HH:MM:SS) -- for a screen that asks the date on a
machine kept on the host's clock.  Typed fields go with the next key; fields typed and never
sent are a mistake.

### Expectations

A phase fails in two ways.  Its path -- a step's goal that does not come within its budget, the
end it must reach, a `fail` line, an unknown screen, a stall, an action that cannot be done --
ends the phase when it fails, and the run with it: the machine is not where the pack says, and
nothing after it would mean anything.  An `expect` is a check on the way: it reads the machine
and changes nothing, so one that does not hold fails the phase -- and the run -- and the phase
goes on, its steps still done and its later expectations still looked at, and the phases after
it still run.  Each expectation is reported with what it found, held or not; one that did not
hold is reported with the screen it read.

| action | |
|---|---|
| `expect time [row N] within DURATION` | the clock the screen shows -- its first HH:MM:SS, with the MM/DD/YY before it on that row when there is one; on row N, or anywhere -- is within that much of the host's clock |
| `expect screen MATCHER` | the screen that is up shows what the matcher asks for (`expect screen not "B600FDC0"`).  A step's rules answer the screens that come while its goal is waited for and never see the goal itself; this reads the goal, and a report that must be clean is checked this way |
| `expect file "PATH" MATCHER` | a file of the machine's, by its path in the machine's directory, holds what the matcher asks for, its lines read as a screen's rows: a printer's job (`expect file "printers/30-31/000001.txt" "E N D  O F  L I S T I N G"`).  A file missing does not hold |
| `expect same "PATH" "PATH"` | two files of the machine's hold the same bytes: one listing printed on two printers (`expect same "printers/2.0.1/000002.txt" "printers/2.1.1/000002.txt"`).  The failure names the first byte and line that differ |

## Determinism

With `clock instructions` and the identity given to `init`, a run is reproducible instruction
for instruction until the first key ([contributing.md](contributing.md#the-landmark)); after it,
the instruction a key lands on depends on the host.  So the instruction counts in the report
are a record, compared by reading, and the verdict is functional.

## The packs are here; the media are not

`qa/packs/v4r4-install.pack` and `qa/packs/v4r5-install.pack` take V4R4 and V4R5 from blank disks to a normal IPL the way an operator
would at the panel -- plugged in and standing by, a type D IPL in manual, the install, a
power-down to standby, a type A IPL in normal, a power-down -- and names the release's screens,
the keys that answer them, the panel's SRCs and the install's stages as steps, the screens
that would mean a regression as failures, and an expectation that the guest's clock stays with
the host's.  The two differ only where the releases do: V4R5 asks no planned operating system
during its licensed internal code install, and it looks for its install media on tape devices
for five minutes before the volume message and again before the install screen, as the real
machine does, so its chain takes about 35 minutes to V4R4's 16.  The media are the operating
system's: give
`--media` a directory or a URL laid out as the pack's `media` lines name them.  The CI runs one
pack, the System/38's, whose media are public ([below](#the-system38s-media)); the others'
media it does not have, so a pull request carries their pass run on the contributor's machine
([A QA pass for a pull request](#a-qa-pass-for-a-pull-request)).  A run's
transcripts hold the guest's screens.

`qa/packs/v4r4-install.pack` and `qa/packs/v4r5-install.pack` run the machine under the simulator
environment, which their `machine` line names (`--environment simulator`; `init` declares the
hardware environment unless told).  The hardware environment ([The firmware
environment](configuration.md#the-firmware-environment)) has its own packs,
`qa/packs/v4r4-install-hardware.pack` and `qa/packs/v4r5-install-hardware.pack`: the same packs
with the hardware environment declared, `chassis machine environment = "hardware"` after the
`machine` line.  Every step holds as it is: the IPL that ends the licensed internal code install is
the service processor's, carried out within the run, and the install goes on from it as it does
under the simulator environment.  A change to the machine, the bus or the service processor
carries a pass of both environments.  `qa/packs/v4r5-install-820-hardware.pack` is the V4R5
hardware pack with an 820's VPD over the 150's system unit (`--model 820 --feature 2395
--hardware-model 150`), through all three phases.  `qa/packs/v5r2-install-810-hardware.pack` takes
V5R2 the same way under the hardware environment with an 810's VPD over the 150's system unit
(`--model 810 --feature 2466 --hardware-model 150`, 512 MB of main store): the licensed internal
code install, the operating system's install from its two discs, and a normal IPL.
`qa/packs/v5r1-install-820-hardware.pack` takes V5R1 the same way with an 820's VPD over the
150's system unit (`--model 820 --feature 2395 --hardware-model 150`, 512 MB of main store); V5R1
asks no install device type, as V4R5 does not.

`qa/packs/v4r3-install-hardware.pack` takes V4R3 the same way, under the hardware environment
only (V4R3's licensed internal code has no partition interface for the simulator environment's
set); its panel shows no C6004100, so that step is not in it, and it waits through V4R3's own
redisplayed install menu and the install status that stands with its read armed.

`qa/packs/v4r1-install-hardware.pack` takes V4R1, the Advanced/36 release, from a blank disk
under the hardware environment in one phase: the licensed internal code install with SSP as the
planned operating system (the install asks it), the code's IPL from the disk, the SSP install
from its own disc (the generation and reload, then SSP's IPL from the disk in manual mode) and
the sign-on to the System/36 main help menu.  It runs on the disc set's own names under `V4R1/`.

`qa/packs/v4r5-restricted-hardware.pack` starts from the installed system the V4R5 hardware pack
keeps as `os` (`--from` names the directory holding it) and takes it into the restricted state --
an attended IPL, "Start system to restricted state" on IPL Options -- where the controlling
subsystem alone runs and the console's job is the only one that can: as idle as OS/400 is made.
It reads the guest's clock against the host's at once and after two and five idle minutes, and
its instruction count is the measure of the idle machine's cost.  The restricted state is also
what a licensed-program install asks for.

`qa/packs/v4r4-dst-format-hardware.pack` takes V4R4's other way onto a blank disk: from the
install disc's menu to the dedicated service tools, Work with disk units, Initialize and Format
on a 6607, then the licensed internal code install onto the unit the format cleared, as far as
the system's own IPL and its disk configuration report.  The format reads back sectors it wrote
before the unit's Initialize, and fails the phase on the first A6xx0244 the system posts if they
are not cleared.  It needs only the install disc.

`qa/packs/v1r1-b10-6140-load.pack` loads the 6140 workstation controller of a 9404 B10 on IBM's
own code ([impi.md](impi.md)): four displays and three printers on its cable, an operator at
every display at once.  The console of such a machine is display 2.0.0's plain terminal, and
the runner types at it as a person does -- it reads the glass the terminal draws, finds the
input fields by their underscores, and moves the cursor with the keyboard's own keys -- so a
machine with a twinax display at 2.0.0 on a controller in card position 2 and no
`[station."0.0"]` needs nothing said.  The pack installs V1R1 from blank disks, lets the system
configure the seven stations, then has the displays work together, the printers print
together, one saved listing go from printer to printer (`expect same`), and powers down from
the console.  The card tells in the operator log of a station it left unpolled longer than the
attachment's 270 ms, and the pack checks it told of none.  It needs the two V1R1 SAVSYS
cartridges.

`qa/packs/v1r1-b10-install.pack` is the short pack of the same machine, with the console and one
printer on the cable: the install from blank disks to a sign-on, then an IPL of the installed
disk, a sign-on and a library listing printed on the cable's printer, then a library saved to a
blank cartridge, the cartridge loaded again from its file, and the library restored from it.  It
takes about fifteen minutes on a fast host, on one processor as well as on many.  It needs the V1R1
distribution tape.

The install of a B10 asks for its model-unique tape.  Every B10 pack loads the stand-in that
`solstice init` leaves in the machine (`media mulic = in machine
"storage/model-unique-lic.tap"`), so none needs the tape that came with a B10.

`qa/packs/v2r1-install-b10.pack` and `qa/packs/v2r3-install-b10.pack` install OS/400 V2R1 and
V2R3 on the same own-code B10 ([impi.md](impi.md#the-2507-on-its-own-code)) from blank disks in
one phase: a type D IPL in manual from the distribution tape, function 24 at the card's panel,
the model-unique tape, the card's own IPL from the new disk to C6xx4307, the distribution tape
loaded again, the operating system with both disk units in the system ASP, the first sign-on,
the Main Menu, and PWRDWNSYS, whose power-off the pack checks by its SRC D1008000 before the
machine's exit.  The 5225 `init --own-code` declares at 2.0.1 stays: it is the install's PRT01.

They need the release's distribution tape, `v2r1/v2r1dist.tap` or `v2r3/v2r3dist.tap` (what
`qa/packs/v2r1-distribution-tape.pack` and `qa/packs/v2r3-distribution-tape.pack` write).  They
run on the card's ROM stand-in: no image of the ROM is needed.

`qa/packs/v3r2-install-b10.pack` does the same for OS/400 V3R2: the same walk, then the date
and time at IPL Options, which the system asks for on this machine.  Its medium is the
one-volume master tape the A02 pack names, `V3R2-2924/os400_v3r2master.tap`; it too runs on the
ROM stand-in.

`qa/packs/v3r2-install-a02.pack` takes V3R2 on the CISC A02 ([impi.md](impi.md)) from a blank
disk to a normal IPL: a type D IPL in manual from the master tape, the licensed internal code
installed from the stand-alone utility at the panel (one `panel cpfunction 24`), the IPL the
system asks for itself, the operating system from the same tape, the
first sign-on, IPL Options and the Main Menu, then `PWRDWNSYS`, which powers the machine off, and
an IPL of type A at keylock normal of the kept disk back to the Main Menu.  Its `machine` line
names no `--tape`: the load-source disk is blank, and the utility asks an A02 for no
model-unique tape; it fails the phase if the utility asks for one.  Main store is 32 MB, the
size `init` declares, above the 16 MB where frame words take a unit
([impi.md](impi.md#main-store)); `--main-store N` in the `machine` line runs it at N MB, up to 2040.  `qa/packs/v3r2-licpgm-a02.pack`
installs the same way, starts the installed system in the restricted state, and installs the
licensed programs from the same tape, loaded again, from the LICPGM menu, then shows the install
history.  Their medium is `V3R2-2924/os400_v3r2master.tap` under `--media`: the V3R2 master tape,
one volume holding the licensed internal code, the operating system and the licensed programs, so
the install asks for no next volume, and the packs fail if it asks for one (CPA2053).
`qa/packs/v3r2-install-f02.pack` and `qa/packs/v3r2-licpgm-f02.pack` are the same two on the F02,
whose load source `init --factory-from` writes as the factory disk, so that the licensed internal code
installs from the master tape alone, with no model-unique tape.
`qa/packs/v3r2-install-200.pack` installs V3R2 on the CISC 9404-200 (`--model 200 --main-store 16`,
`917B-001` MFIOP, blank `6606-030` load source, `6378-001` tape at position `07`, feature `2030`)
from the same master tape through all three phases, taking V3R2's time-limited system-password
bypass grace period during initial install ([The firmware environment](configuration.md#the-firmware-environment))
and verifying `DSPSYSVAL QMODEL` (`200`), `DSPSYSVAL QSRLNBR`, and `WRKHDWRSC TYPE(*STG)` (`917B`,
`6606`, `6378`) after normal A-IPL.

The OS/400 V2 packs ([The 9402 D02 and F04](impi.md#the-9402-d02-and-f04)) start from what you
bring: a distribution tape, or an installed system's disk images. `qa/packs/v2r1-install-d02.pack`
installs a blank D02 from a V2R1 distribution tape (GO LICPGM option 40) or a SAVSYS cartridge,
`v2r1/v2r1dist.tap` under `--media`, to the Main Menu and its licensed programs, and keeps the
disk as `d02`. `qa/packs/v2r1-distribution-tape.pack` IPLs that disk (`--from` the run's `kept/`,
made with `--keep`) and writes a distribution tape with option 40 onto a writable cartridge at the
same name (an empty file is a blank one; give the run a media root of its own), from which the
install pack installs again. `qa/packs/v2r3-distribution-tape.pack` IPLs an installed V2R3 system
kept as `d02` (declared `--model D02` with its 6104-030 load source and `[tape] type =
"6343-001"`) and writes a distribution tape, `v2r3/v2r3dist.tap`, and
`qa/packs/v2r3-install-d02.pack` installs a blank D02 from it; their steps name what the system has
(its password, its tape device, its printer, its options of 5738SS1), which another system
changes. The passes a pull request cites for these packs were run on media the packs name; the packs
are the record of what ran.

`qa/packs/s38-cpf.pack` takes the System/38 ([s38.md](s38.md)) from two unformatted 62PC drives
to CPF's sign-on, the way its service representative and operator would: the alternate IMPL of
SM1, the service monitor, from the Service Library diskettes with the maintenance mode switch
on (`boot 20M`, its CE menus); Auxiliary Storage Initialization of drive 1, MCR Update to
declare drive 2 to the machine configuration record on its diskette, and the initialization of
drive 2; Link Load of the vertical microcode onto the drives; the VMC's own IPL from the disk
(`boot 50`), which ends in its check stop with no CPF to start; the CPF install through the
alternate IPL (`boot 52 tape`) from the installation diskette in slot M1.1, the
INSTALL TYPE PROMPT, the installer loading QSYS from the tape, the sign-on and START CPF to the
COMMAND ENTRY DISPLAY; and the everyday IPL back to the sign-on.  Phase 9 does all of it again
the operator's way, as the README tells it, in one run that stands by (`boot plugin`): the
panel's switches set and Power On pressed (`start panel switches 20M; panel power on`), Load
between SM1's functions, the installation diskette put in magazine 1 and the reel mounted
while the machine runs (`media diskette M1 aipl`, `media load tape`), the switches at 52 and
Load, and after the install power off, the switches at 0 Normal and Power On to the sign-on.
Phase 10 is the tape unit on AWSTAPE reels: from the installed disk, the 3430 varied on,
DSPTAP's labels of a composed reel of text records the runner builds (`media text = built
text-tape aws`), the records copied to a printer file and shown, then INZTAP on a blank
cartridge the runner makes (`media save = built blank aws`), a library saved to it, deleted and
restored from it, and a data area's value read back.
Phase 11 saves to a diskette and restores from it on the installed system: a blank diskette the
runner makes (`media blank = built blank-diskette 2d-1k`) in I/O slot S1 (`diskette S1 blank`),
`INZDKT` (every cylinder formatted, written and verified),
`SAVLIB` of QGPL onto it, `DSPDKT` and `RSTLIB`, every 72MD command held to the diskette
([s38.md](s38.md#what-the-72md-checks)).
Phase 12 saves a library to diskette with its data compressed and restores it, from the
installed CPF: `INZDKT` of a new diskette in I/O slot S1 (the same blank, `diskette S1 blank`),
a library of a few objects created in the run (a data area, a message file with two messages, a
job description, an output queue, a physical file holding the library's own listing), `SAVLIB
... DTACPR(*YES)`, `DSPDKT` of the volume (an expectation that its data is compressed),
`DLTLIB`, `RSTLIB` (six objects restored) and the restored objects displayed.  The save
compresses the objects with the processor's CVTCS and the restore reads them back with CVTSC,
so the phase pins both, and the restore's end-of-sector padding (#163).
Phase 18 prints to a twinax printer: the pack declares the work station controller at OU 30 and
a 5256 at its unit address 31 (`chassis work_station.30-31 output = ...`), and on the installed
CPF the controller's description is made (`CRTCUD`), the printer's (`CRTDEVD ... WSCADR(310703)`),
both varied on, `DSPLIB LIB(QSYS) OUTPUT(*LIST)` printed straight to the device (`OVRPRTF ...
SPOOL(*NO)`), the lines/inch message answered, and the device varied off, which ends the job:
an expectation reads the job's file, the listing to its last line (some 47 pages, many windows
of the session's pacing; [s38.md](s38.md#printers)).
Its media are the twenty
diskettes of the **IBM System/38 5381 Service Library** (as the ImageDisk files a floppy
archiver writes) and the **Control Program Facility
(5714-SS1) distribution tape** as a SIMH `.tap`, named under `--media` as those files are
named; the installation diskette is not a medium you supply: the runner builds it from the tape
(`media aipl = built from tape`), the diskette CPF's own SAVSYS writes, made before there is a
system to write it.  Every screen comes by itself: nothing in the pack presses System Request.
On a fast host its phases take about 1 s, 1 s, 2 s, 2 s, 7 s, 2 s, 57 s, 6 s, 75 s, 30 s, 11 s
and 15 s, about four minutes in all.

`qa/packs/s38-cpf-3410.pack` is the same install (phases 1-8) from the 3410 tape unit at OU
X'15' (`[tape] type = "3410"`).  The configuration record names the 3430 too, and the installer
takes the 3430 while the record has one, so its MCR Update also deletes the 3430: a System/38
whose one tape unit is the 3410.  The install creates the 3410's control unit QTAPE offline at
CPF start, so phase 7 ends with `CHGCUD CUD(QTAPE) ONLINE(*YES)` and PWRDWNSYS, and phase 8
checks that CPF's start varied it on.  Phase 9 saves a library to the 3410 on a blank reel the
runner makes (`media save = built blank tap`) and restores it, as s38-cpf.pack's phase 10 does
on the 3430.  Its media are s38-cpf.pack's.

`qa/packs/s38-cpf-9332.pack` does the same for the Service Library's own configuration, one
62PC and a 9332 model 400 (`drives 1 9332`): Auxiliary Storage Initialization of the 62PC, then
Add All New DASD and Perform Pending Initializations for the 9332's two actuators, Link Load,
the VMC's IPL, the CPF install and the everyday IPL ([The 9332](s38.md#the-9332)); it takes the
same media.  Its seven phases take about 1 s, 2 s, 3 s, 22 s, 2 s, 2m35s and 15 s.

`qa/packs/s38-cpf-9335.pack` is that pack with a 9335 model B01 in the 9332's place (`drives 1
9335`) and one phase more, its second: MCR Update deletes the 9332's two entries from the
machine configuration record, adds a 9335 B01 at C0 and at C1 and copies the record to SLV1B
([The 9335](s38.md#the-9335)).  Its eight phases take about 1 s, 4 s, 3 s, 4 s, 24 s, 3 s,
2m40s and 16 s.

`qa/packs/s38-cpf-wsc.pack` is `s38-cpf.pack` to its everyday IPL on the basic work station
controller: phase 3's MCR Update also makes WSC1 (OU 30/31) a WSC with no IOC RAM, so the VMC
starts it from its ROS; phase 9 runs CPF's automatic configuration (QWSC1, TYPE(WSC)) and powers
down; phase 10 describes a 5252's two halves, a 5251-1 and a 5251-11 on it, checks CPF's refusal
of a 5252 on the WSCE (reason 1304) and of unit address 20 on the WSC (1308), varies them on and
starts a subsystem that binds them and writes their sign-ons ([The basic
WSC](s38.md#the-basic-wsc-the-5252-and-the-5251-1)).  Its ten phases take about 2 s, 3 s, 4 s,
3 s, 19 s, 2 s, 43 s, 12 s, 25 s and 22 s.

`qa/packs/s38-cpf-3370.pack` is the 9335's pack with a 3370 model 1 in its place (`drives 1
3370`): MCR Update deletes the 9332's two entries and adds a 3370 A11 at C0 and at C1, on string
1 of the processor's file attachment, which a Model 2's record takes ([The 3370](s38.md#the-3370)).
Its eight phases take about 2 s, 4 s, 2 s, 9 s, 19 s, 2 s, 46 s and
14 s.
`qa/packs/s38-cpf-3370x4.pack` fills the string: four 3370s, eight actuators at C0-C7 (`drives
1 3370 4`), an A11 at C0 and C1 and a B11 at each of C2-C7, the string's model A and its three
model Bs. Its eight phases take about 3 s, 8 s, 4 s, 30 s, 18 s, 4 s, 44 s and 15 s.
`qa/packs/s38-cpf-3370-2x4.pack` is the same string of model 2s (`drives 1 3370-2 4`; A12 and
B12), 2.9 GB: about 4 s, 9 s, 4 s, 39 s, 18 s, 5 s, 42 s and 14 s.

### The System/38's media

The S/38 pack's media are public, and `qa/media/s38-media.sh DIR` fetches all 21 into `DIR`
under the names its `media` lines use (about 58 MB, with `curl`):

* the twenty Service Library diskettes from the Internet Archive's item `system_38_microcode`
  (`https://archive.org/download/system_38_microcode/`), laid out as the two magazines:
  `DIR/M1/01-SLV1A.imd` ... `DIR/M1/10-SLV1R.imd` and `DIR/M2/01-SLV2A.imd` ...
  `DIR/M2/10-SLV2K.imd`, each named by its slot and its volume, as
  `solstice media MACHINE --diskette load M1 DIR/M1` takes a magazine;
* the CPF distribution tape `DIR/5714-SS1_R8M0_Control_Pgm_Facility_3-26-87.tap` from bitsavers'
  IBM System/38 directory (`https://bitsavers.trailing-edge.com/bits/IBM/System_38/`).

```
qa/media/s38-media.sh s38-media
crates/target/release/solstice-qa run qa/packs/s38-cpf.pack --media s38-media
```

A file already in `DIR` at its size is not fetched again, and every size is checked at the end.
`S38_MEDIA_URL`, when set, names a directory of your own holding the 21 files under their
archives' names (`5381-2_31944_PER17_110388_M1.01_SLV1A.imd` and so on, as the Internet Archive
names them), and the script fetches every one from it instead.  The CI's `s38` job (in
`.github/workflows/ipl.yml`) runs the script into a directory it caches, keyed on the script,
then the pack; the repository variable `S38_MEDIA_URL`, when set, is passed to the script.

## The debugger's live checkpoint test

`live_restores_of_one_checkpoint_reproduce_the_steps_events_and_state` (in `solstice-system`,
`debug/families/checkpoint_live.rs`) is the debugger's checkpoints measured on a real IPL.  It
runs a type D IPL from the install disc under the instruction clock, saves a checkpoint, runs
`N` steps, restores the checkpoint and runs the same `N` steps again, twice, and asserts that
every pass ends at the same step and PC with the same registers, the same events in its window,
the same state sections (all but the wall time) and the same sectors written, that the DASD
image is the one it was before the checkpoint, and that the run's checkpoints are kept.  It is
ignored unless asked for, and does nothing without its environment:

| variable | |
|---|---|
| `CHECKPOINT_LIVE_MACHINE` | a machine directory made by `solstice init`, its clock on instructions (as for [the landmark](contributing.md#the-landmark)) |
| `CHECKPOINT_LIVE_CDROM` | the install disc the D IPL reads (`I_BASE_01.iso`, plain or compressed) |
| `CHECKPOINT_LIVE_OUT` | a directory for its record (`live.jsonl`), the checkpoints' packages and their overlays |
| `CHECKPOINT_LIVE_AT` | the step the checkpoint is saved at (default 20,000,000) |
| `CHECKPOINT_LIVE_STEPS` | `N`, each pass's steps (default 80,000,000) |
| `CHECKPOINT_LIVE_EXPECT_WRITES` | set: the passes must have written the disk |

```sh
CHECKPOINT_LIVE_MACHINE=ref CHECKPOINT_LIVE_CDROM=MEDIA/I_BASE_01.iso.bz2 CHECKPOINT_LIVE_OUT=live \
  cargo test --release -p solstice-system live_restores -- --ignored --nocapture
```

A change to the checkpoints, the overlays or the state file carries a run of it.

## A QA pass for a pull request

A change to the machine, the bus, a device or the console is run through the install pack
before it is reviewed, on your own machine with your own media:

```sh
(cd crates && cargo build --release -p solstice -p solstice-qa)
crates/target/release/solstice-qa run qa/packs/v4r4-install.pack --media MEDIA
crates/target/release/solstice-qa summary qa-results/V4R4-<date and time>
```

The V4R4 pack is the pass a pull request carries; the V4R5 pack is run as well when the change
is to something the releases do differently (the install's media search, the service processor's
store, the clock).  A change to the CISC machine carries a pass of
`qa/packs/v3r2-install-a02.pack`, and of `qa/packs/v3r2-licpgm-a02.pack` when it touches the
disk, the tape or storage management, and of the V2 packs when it touches what a release does
differently.

`summary` prints the run as a Markdown table -- the phases, their verdicts, wall time and
instruction counts, and each expectation with what it found (the clock readings) -- which goes into the pull request
as it is.  On the wall clock the three phases take about 5, 9 and 1.5 minutes on a fast host.
A change that cannot affect a run (a document, a test of its own) says so in the pull request
instead.

### Tests that need a privilege or a setup

A few tests reach for something an ordinary run has not got, and are `#[ignore]`d with the
reason, which `cargo test` prints beside them; each is run by hand.

**qemu-img, the qcow2 interchange.**  The qcow2 engine's and the overlays' interchange tests
(`qemu_img_checks_reads_and_lists_what_the_engine_writes`, `qemu_img_reads_an_overlay_over_its_image`
and `a_compressed_image_is_refused_naming_the_compression`) have `qemu-img` check, convert and list what the engine writes (and `qemu-io`, which comes with it, read and write it), and
make images for it to read.  They are not ignored: without `qemu-img` on the search path each
prints that the interchange is not checked and passes.  Install it (`qemu-utils` on Debian and
Ubuntu, `qemu-img` on Fedora, `qemu` from Homebrew) to run them; the CI's test job does.  The
tests run it through `solstice_host::tool::Tool::QemuImg`, never by name (the host boundary's
process rule).

**macOS, the vmnet wire.**  Apple reserves vmnet to a run that is root or that carries the
restricted `com.apple.vm.networking` entitlement (Apple's approval is needed for the
entitlement), so `solstice-host`'s wire test needs **root**.  Build as yourself and run the
binary under `sudo`, so that nothing under `target/` is left owned by root:

```sh
(cd crates && cargo test -p solstice-host --test vmnet_wire --no-run)
sudo crates/target/debug/deps/vmnet_wire-<hash> --ignored --nocapture
```

Unprivileged it skips rather than fails, and prints the `sudo` line to run with the binary's own
path in it.  The same requirement holds for a machine: a boot whose `[lan]` asks for vmnet
without the privilege says so in a WARNING and brings the LAN port up unwired, so a declaration
written on Linux still boots.

**Windows, the TAP adapter.**  `a_tap_adapter_set_up_answers_the_guest_and_nats_its_echo` needs
a TAP-Windows6 adapter named `solstice0` and the network around it
(`docs/windows-networking.md`); running the machine itself needs no privilege.

### Failures that are known

| what | how it shows | |
|---|---|---|
| the licensed internal code's install terminates very immediately (an erratum of the release, on this machine about one run in forty) | phase 1 ends `GUEST` with SRC B6000103 during *Initialize the Disk* | run the pack again; a second one is a finding |
| the guest's clock runs ahead of the host's after a burst of instructions above the declared rate | `expect time` fails: the screen's clock seconds ahead of the host's, never behind; the run goes on, and the rest of it counts | a finding against the clock, not the change, unless the change is to the clock |

A failure outside this table is the pull request's to explain.
