# Design: shirabe takes a job, keeps it and says what became of it

This is the design of the program without its look-up. The look-up (Issue 2) and the question to the person (Issue 3) build on it.

## In short

- Rust, three direct dependencies: `serde`, `serde_json`, `toml`. No database, no async runtime, no network code.
- One folder, open to its owner alone, with one small file for each job. `forget` replaces that file by one without texts, so nothing has to be scrubbed out of a database.
- One resident service, `shirabe serve`, started by systemd (Linux) or launchd (macOS). The commands never start work; they only read and write the folder.

## Commands

The caller is one program of the same person on the same machine. It runs these commands; shirabe never calls it and opens no port.

| Command | stdin | What it does |
| --- | --- | --- |
| `shirabe who` | none | Prints the desk's name D, its folder F and its ceilings |
| `shirabe ask --desk D --folder F --key K --minutes M --cost C --currency CUR --wait-hours W` | the request | Writes the job down with these limits. The same key with the same bytes and limits is the same job; with others it is refused |
| `shirabe show --desk D --key K` | none | Prints the job. Changes nothing |
| `shirabe answer --desk D --folder F --key K --question Q` | the answer | Answers the question that waits (Issue 3; until then refused as `question`) |
| `shirabe cancel --desk D --key K` | none | Ends the job. An ended job stays as it ended. An unknown key is written down as cancelled |
| `shirabe forget --desk D --key K` | none | Ends the job if it runs, deletes its texts, keeps the key and the numbers. Also for an unknown key |
| `shirabe serve` | none | Runs the service |

- An answer: `{"interface": 1, "desk": D, "folder": F, "job": {...}}`; for `who`, `"most": {"minutes", "cost", "currency", "wait_hours"}` in place of `job`.
- `state` is one of `waiting`, `working`, `question`, `done`, `failed`, `cancelled`, `forgotten`, `none`; `reason` one of `time`, `cost`, `provider_limit`, `interrupted`, `no_answer`, `error`.
- A refusal: `{"interface": 1, "desk": D, "folder": F, "refused": R}`, R one of `limit`, `busy`, `key`, `question`, `desk`. This call took nothing.

## The interface, made exact

| Point | Form |
| --- | --- |
| `cost`, `most.cost` | A JSON string holding a decimal amount with 2 to 6 decimals: `"0.00"`, `"1.25"`, `"0.000001"`. Never negative. A string, because a JSON number can lose digits in a reader that uses floating point |
| `--cost` | Digits, then optionally a point and 1 to 6 decimals: `1`, `1.00`, `0.25`. Compared as an amount, so `1` and `1.00` are the same limit |
| `--minutes`, `--wait-hours` | Whole numbers from 1 |
| A well-formed number too large to hold | Above any ceiling: `limit` |
| `--currency`, `currency` | Three capital letters |
| `runner_seen_at` | Whole seconds since 1970 (UTC), or `null` when no service ever ran. It is the time the service was last alive, whatever job is shown |
| K | 32 lower-case hexadecimal digits (128 bits). D has the same form. Another form is a malformed call |
| Fields of `job` | Always there: `state`, `taken`, `answered` (`null` when no answer was taken), `worked_seconds`, `cost`, `cost_final`, `runner_seen_at`. Only where they apply: `question`, `page`, `reason` |
| Unknown key in `show` | `state` `none`, `taken` false, `answered` null, `worked_seconds` 0, `cost` `"0.00"`, `cost_final` false (nothing has ended; an `ask` may still come). Never given for a key whose file cannot be read: the command fails |
| `busy` | Another job has not ended (`waiting`, `working` or `question`). A job that waits through a restart is that one job, so there is no queue |
| `--folder F` on `ask` and `answer` | F exactly as `who` printed it, compared byte for byte with the F this call would print. Another F is refused as `desk`, before stdin is read and before anything changes. Left out, the call is malformed |
| Order of the checks in `ask` | `desk` (D, then F), then `limit`, both before stdin is read. Then under the lock: D and F again; a known key gives its job (same bytes and limits) or `key`; then the ceilings again; then `busy`; then the job is written |
| Order in `answer` | `desk` (D, then F) before stdin; then stdin; then `question` |
| Text on stdin | UTF-8. Anything else is a malformed call, since an answer in JSON could not give it back |
| `desk` in a refusal | The name of the desk that answers, not the D it was given |
| Exit code | 0 when a JSON object was printed, a refusal included. 1 when the command failed. 2 when the call itself is malformed. With 1 and 2 stdout is empty and stderr says why. A caller can go by the JSON alone |

What follows from these:

- The ceilings are read again under the lock, because the service may have started with others while the caller was still sending the request. A job is never written above the ceilings then in force, nor while a faulty setting stops the service.
- A failed `ask` (exit 1) is ambiguous. `refused` is printed only on paths that took nothing.
- An `ask` for a known key that is called after a ceiling was lowered below its limits is refused as `limit`; `show` still tells what became of the job. If the ceiling falls, or a setting becomes faulty, only while the text is still being sent, the known key gives its job, since nothing new is written. A job once taken keeps its own limits.
- The same `ask` for a job that was taken and then cancelled gives that job, `cancelled`. After `forget`, or for a key closed before any job came, every `ask` is refused as `key`.
- A desk moved between `who` and `ask` has the same D and another F. That is why `ask` and `answer`, which carry a text, also carry F. `show`, `cancel` and `forget` carry D alone: they send no text, and a moved desk must still be reachable.
- K, requests, pages and answers never appear on stderr or in a log. A malformed call is described without repeating its values, and a file of the record that cannot be read is described without its key or content.

## Language and crates

Rust: one program file for both systems with no runtime beside it; file locks (`File::lock`), file modes, atomic rename and full sync to disk are in the standard library; states and refusals are closed lists that the compiler checks.

| Crate | Why |
| --- | --- |
| `serde` (derive), `serde_json` | Answers on stdout and the files of the record |
| `toml` (only `parse`, `std`) | The settings file. Its `DeTable` keeps a number as it was written, so an amount never passes through floating point |
| `tempfile` (tests only) | A throwaway home folder for each test |

Not taken:

- `rusqlite`: texts would stay in free pages and the write-ahead log unless scrubbed.
- `clap`: a few commands whose options are all required, once each.
- Crates for time, random numbers or `libc`: whole seconds, `/dev/urandom` and the standard library do. Two C functions, `setrlimit` and on Linux `prctl`, are declared by hand.

## Where things are

| | Linux | macOS |
| --- | --- | --- |
| Folder F | `<home>/.local/share/shirabe` | `<home>/Library/Application Support/shirabe` |
| Settings | `<home>/.config/shirabe/settings.toml` | the same |

- Both are found from `HOME` alone. The `XDG_*` variables are ignored on purpose: a service manager and a caller often have different ones, and the two sides would then use two folders.
- The settings are outside F, because F is to hold nothing of the person's besides the key and the record.
- F is printed with links followed. A path that is not UTF-8 cannot be printed exactly, so there every command and the service stop.
- The service makes F and `jobs/` with mode 0700 and its files with 0600. If F or `jobs/` is itself a link, is no folder, or is open to group or others, the service and every command stop and say so; nothing is repaired silently.
- Moved to another machine or home, the folder keeps D and prints another F.
- The commands never make F. Before the first start of the service they fail and say that.

What is in F:

| File | Holds | Written by |
| --- | --- | --- |
| `record.json` | D; the ceilings in force, or the faults of the settings that stopped the last start; the key of the newest job | service at start; `ask` (newest key) |
| `jobs/<K>.json` | One job: its limits, request, state, page, reason and numbers | `ask`, `cancel`, `forget`, service |
| `alive.json` | When the service was last alive | service, at a good start after `record.json`, and every 30 s |
| `lock` | Nothing; held for each change | all but `show` and `who` |
| `serving` | Nothing; held by the service as long as it runs | service |
| `new`, `jobs/new` | The next content of one file, renamed into place within its own directory | whoever holds `lock` |
| `key` | The provider's key; read from Issue 2 on | the person |

- **Each change** is made under `lock`: write `new` in the directory of the file it replaces, sync it, rename, sync that directory; only then does the command answer. A reader sees the old file or the new one, never a half. A command that is killed loses the lock with the process. Whoever takes the lock first looks again whether F and `jobs/` are still folders of their owner alone, then removes any `new` left behind in either place, so no text stays there. A command that finds the job already as it should be syncs `jobs/` before it answers, since the one that wrote it may have been killed before its sync.
- **`ask` writes the newest key first, then the job.** Killed in between, the pointer names a job that does not exist, which counts as no job. The other order could leave an accepted job that the service never sees. A job file that exists but cannot be read is not that case: `ask` then fails.
- **stdin is read before the lock is taken**, so a slow caller holds nobody up.
- **Nothing lost is made anew.** `jobs/` is made only at the first start, before `record.json`. If `record.json` is there without `jobs/`, or is missing while `alive.json` or any file in `jobs/` is there, the service stops. It never invents a second D for a desk that has served, and never opens a used key again.
- A record or job file that is not a plain file, a link included, counts as unreadable. So does a `record.json` without its newest key (`null` when there is none), or in which D or that key has another form.

## The life of a job

| From | By | To |
| --- | --- | --- |
| no file | `ask` | `waiting`, `taken` true |
| no file | `cancel` / `forget` | `cancelled` / `forgotten`, `taken` false, cost 0, `cost_final` true |
| `waiting` | service | `working` |
| `waiting` | `cancel` / `forget` | `cancelled` / `forgotten`, `cost_final` true |
| `working` | service, when the look-up returns | `done` with `page`, or `failed` with `reason`; `cost_final` true |
| `working` | service, when time or cost is used up | `failed`, `time` or `cost`; `cost_final` **false** until the look-up has stopped |
| `working` | `cancel` / `forget` | `cancelled` / `forgotten`, `cost_final` **false** until the service has stopped the work and written the last numbers |
| `working` | service, when it has no look-up for it (at its start, or once a damaged file was mended) | `failed`, `interrupted`, `cost_final` true |
| any ended state | `forget` | `forgotten`; numbers kept, `cost_final` as it was |
| any ended state | `cancel`; `forget` of a forgotten one | no change |

- The service reads the job again under the lock before each write. If a `cancel` or `forget` came first, it writes numbers alone, so a page that arrives late is dropped and an erased text cannot come back.
- `forget` writes a file with the key, the state `forgotten`, `taken`, `answered`, `worked_seconds`, `cost` and `cost_final`. Limits, request, question, answer, page and reason go.
- `cost_final` cannot stay false for good: each start of the service looks through all jobs once and settles any that ended while no service ran. A start that a faulty setting stops does this too, so that no job says `working` until somebody mends the settings. A `waiting` job waits on.
- With each sign of life the service looks through the whole record again, as at its start, but for the job at work. So a job whose damaged file was mended is settled within 30 s without a new start, and a record or `jobs/` that is lost, damaged or at odds with a waiting job stops the service within that time, also in the middle of a look-up.
- The newest key says which job may begin, but it is not trusted alone, since an older copy of `record.json` may have been put back. `ask` looks through all jobs and is `busy` if any has not ended. A waiting job that is not the newest stops the service (exit 78) until the person has forgotten it: whether it has worked before, nobody can say.
- No file of a job is ever removed, so no key is ever free again. This is one small file for each job ever asked.
- A job file that cannot be read does not stop the service: such files are counted on stderr and left alone. A command that needs one fails. If it is the newest job, every new `ask` fails until the person has mended it, since nobody can say whether that job has ended. The README says how to mend one, and that deleting it frees its key.

What `forget` does not cover: freed blocks of the disk, swap, a backup of the whole machine, and copies or second names of a file that somebody made. shirabe makes no backup; the README says how to leave the folder out of the machine's.

## The service

- `shirabe serve` makes the folder if there is none, then takes `serving`, or stops if another service holds it. Only then does it write, so a second one cannot change the values in force.
- It reads the settings, settles what the last run left, writes the ceilings or the faults into `record.json`, and looks for a waiting job twice a second.
- The look-up runs on a thread of its own. Meanwhile the service writes `alive.json` and the job's `worked_seconds` every 30 s, and `cost` whenever the look-up reports a new one. Time in which the machine sleeps is not worked time.
- It ends a job as `failed`: `time` when its minutes are used up, `cost` when its cost has passed its limit, also when a page came with that cost. The wait for an answer is only stored; it has no effect before Issue 3.
- The look-up is a trait with one method: it gets the request, a way to report cost, and a stop signal it can wait on at any time, whether or not it has a cost to report. It returns a page or a reason.
- The service raises the stop signal on `cancel`, `forget`, used-up time and used-up cost, and starts no other job until the look-up has ended. If it has not ended 60 s later, the service aborts, and the next start settles the job. So a look-up that hangs cannot keep `cost_final` false or overlap the next job. The 60 s are fixed in the code.
- `shirabe` itself has no look-up yet. A job it is given ends `failed`, `error`, cost 0.
- The stand-in is a second program, `shirabe-stand-in`, which runs the same service code with a look-up steered by files in `<home>/stand-in/`, outside F. The shipped program thus has no hidden switch for tests. The README's install line names `--bin shirabe` alone.

How the service ends, and whether it is started again:

| End | How | Started again |
| --- | --- | --- |
| A faulty setting; a folder that is a link or open to others; a record or `jobs/` lost or unreadable; anything in F that permissions keep the service from; a waiting job that the record does not name | exit 78 | no: the person mends it first |
| Another service runs | exit 1 | systemd tries again; launchd does not |
| A look-up that does not stop, a panic, any other error (a full disk) | abort (SIGABRT) | yes, by both |
| SIGKILL | | systemd yes; launchd not before the next login or a start by hand, since it counts only crash signals |

- `service/shirabe.service`: a systemd user unit with `Restart=on-failure`, `RestartSec=10`, `RestartPreventExitStatus=78` and `LimitCORE=0`. `loginctl enable-linger` is needed for a start before the person logs in.
- `service/shirabe.plist`: a LaunchAgent with `RunAtLoad`, `KeepAlive` with `Crashed`, core size 0, and stderr in a log under `<home>/Library/Logs`. It starts at login, not before. launchd starts it again at once, but by its default not more often than once in 10 s. The release build aborts on a panic.
- **No memory dump**, since it would keep a request's text outside F, where `forget` cannot reach it. Before they read anything both programs set their core size to 0 (`setrlimit`) and on Linux also `prctl(PR_SET_DUMPABLE, 0)`, which holds where dumps are piped to a program and the core size does not. If either fails they go no further. The crash report macOS writes holds call stacks and registers, not the program's memory.

## The settings

- A bare number or string in TOML: `most_minutes = 60`, `most_cost = 5.00`, `most_wait_hours = 72`, `currency = "USD"`. No value and no default stands in the code; the first values stand in the README alone.
- The service writes the values it started with into the record, and the commands go by those. A change takes effect when the service is started again.
- Each fault is named with its setting and kind: unset, unreadable, zero, negative. All faults are named, not only the first.
- With the file missing, all four are unset. With a file that is not TOML or cannot be opened, all four are unreadable, with the line of the error where there is one.
- A number in another form is unreadable: a quoted one, a fraction for a whole number, more than 6 decimals, an exponent, one too large to hold. For `currency`, anything but three capital letters is unreadable; zero and negative apply to the three numbers.
- An unknown name is reported on stderr and does not stop the service.
- After a start with a fault, `who` and `ask` fail and name the settings (a wrong D or F is still refused as `desk`). `show`, `answer`, `cancel` and `forget` go on working, so a caller can still learn what became of a job.

## Tests

The tests use nothing of the library. They take the paths of `shirabe` and `shirabe-stand-in` from Cargo's variables, run them as a caller would, and need no port. None is skipped on either system but the two cases named below as Linux only.

| Test | What it shows |
| --- | --- |
| All of these | First, in every case: both programs are there |
| `tests/commands.rs` | Two `ask` calls with one key: the test itself holds `lock`, gives both their request, sees that neither answers, and lets go; both answers show one job, and one job file with the right bytes is there. With different bytes: one job, one `key`. The same without the held lock, many rounds. A service started with lower ceilings, or with a faulty setting, while an `ask` still sends its request: no job is written; for a known key its job comes back. Other bytes or another limit: `key`. Another D, each command: the folder is the same byte for byte. The folder moved to another home after `who`: `ask` and `answer` with the old F are refused as `desk` while stdin is still open, and nothing changes; `show`, `cancel` and `forget` still work there. `desk` and `limit` are refused while stdin is still open. `busy`. A pointer to a job never written is no job; an unreadable newest job makes `ask` fail, and is mended as the README says. `cancel` and `forget` of an unknown key refuse a later `ask` with `taken` false, cost 0, `cost_final`. A malformed call, text that is not UTF-8 included: exit 2, empty stdout, a usage line on stderr, no value repeated. F or `jobs/` open to others or a link: the commands stop. A home that is not UTF-8 (Linux only): they stop |
| `tests/settings.rs` | Each ceiling at two values, a job just within and one just above, same program. A changed file counts after the restart and not before. Each fault of each setting stops the service (exit 78) and is named by the service, `who` and `ask` |
| `tests/service.rs` | The service killed at work: `failed`, `interrupted`, and the look-up was called once; the same when the next start has a faulty setting. A waiting job starts after a restart. A second service stops and changes nothing. A sign of life is written again. `cancel` at work: `cost_final` false, then true. Cost above the limit: `failed`, `cost`. Time used up while the look-up reports nothing: `failed`, `time`, a late page is dropped, `cost_final` becomes true. A look-up that ignores the stop: the service ends by SIGABRT, and the next start settles the job. A damaged `working` job, mended while the service runs, is settled. A lost record, with jobs and without, and a lost `jobs/`: exit 78, and nothing is made anew. The running service cannot be dumped (Linux only: its `/proc/<pid>/environ` is closed to its owner, while that of another process of the test is open). The two service files hold the restart rules and the core size |
| `tests/erasure.rs` | `forget` of a job that waits, works, is done: request and page are in no file of the folder, also after the service has settled the job and after a restart; a `new` left by a killed command is gone too. The numbers are still there |
| `tests/recovery.rs` | A record without its newest key, or with one of another form: the service stops (exit 78), `ask` fails and nothing outside `jobs/` is touched. A record that names no job, or another one, while a job waits: `ask` is `busy` and the service stops until that job is forgotten, also when that comes about while it runs. A record lost or damaged in the middle of a look-up stops it too. A repeated `ask`, `cancel` or `forget` fails if `jobs/` cannot be synced. A job that the record no longer names once the service has the lock is not begun. `jobs/` closed to reading, at a start or while the service runs: exit 78. `jobs/` replaced by a link, or gone, while the service runs: it stops, and nothing behind the link changes. A cancelled job whose numbers were not the last ones, damaged and mended while the service runs, is settled, also when another job is the newest by then. The README's commands for a damaged file, run as they stand: broken off half-way they leave the damaged file in place, they put nothing into a folder or behind a link that stands there, and with a damaged `alive.json` the search names no whole job. An amount with too many decimals is unreadable, a zero included |
| `tests/outputs.rs` | Each command in each state this program can reach, compared with `tests/fixtures/outputs/*.json`. D, F and times are replaced by fixed values of the same type, since they differ on each run and F would hold a machine's path |

- The shortest time limit is a full minute. The service code therefore takes the length of a minute, of the 60 s and of the 30 s from the program that runs it: `shirabe` always gives the real ones, the stand-in those in its files.
- That an `ask` has passed its first checks is shown by its reading: the test sends more than a pipe can hold and keeps stdin open.
- The held lock shows that no `ask` gets past it. It cannot prove that both calls have reached it; the many rounds are there for that.
- The outputs for the state `question` and the reasons `no_answer` and `provider_limit` cannot come up yet. Issues 2 and 3 add theirs.
- No test shows a real start by systemd or launchd, a start after a reboot, or the core size on macOS.
