# shirabe
Looks into one question and returns one page with its sources

shirabe is a small resident program for Linux and macOS. It takes one job at a time from one caller, a program of the same person on the same machine, which runs shirabe's command. It keeps the job and says what became of it. It opens no port.

**There is no look-up yet.** Every job ends as `failed` with the reason `error` and costs nothing. How it all works is in [docs/design.md](docs/design.md).

## Set it up

1. Install the program (Rust 1.89 or later):

   ```sh
   cargo install --locked --path . --bin shirabe
   ```

2. Write the settings into `~/.config/shirabe/settings.toml`, on both systems. All four are needed; these are the first values:

   ```toml
   most_minutes = 60      # whole minutes: ceiling for a job's time
   most_cost = 5.00       # at most 6 decimals: ceiling for a job's cost
   most_wait_hours = 72   # whole hours: ceiling for the wait for an answer
   currency = "USD"       # three capital letters
   ```

3. Let the system start the service.

   Linux, with systemd. The last line lets it start before you log in:

   ```sh
   mkdir -p ~/.config/systemd/user
   cp service/shirabe.service ~/.config/systemd/user/
   systemctl --user daemon-reload
   systemctl --user enable --now shirabe
   loginctl enable-linger
   ```

   macOS. It starts when you log in, not before:

   ```sh
   mkdir -p ~/Library/LaunchAgents
   cp service/shirabe.plist ~/Library/LaunchAgents/
   launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/shirabe.plist
   ```

4. See that it runs. This prints the desk's name, its folder and the ceilings:

   ```sh
   shirabe who
   ```

## Change a setting

Edit the file, then start the service again. Until then the old values count.

```sh
systemctl --user restart shirabe                 # Linux
launchctl kickstart -k gui/$(id -u)/shirabe      # macOS
```

A job at work at that moment ends as `failed`, `interrupted`. A setting that is unset, unreadable, zero or negative stops the service. It is then not started again by itself; `shirabe who` names the setting. Mend it and give the same command.

## Stop and start it

```sh
systemctl --user stop shirabe                    # Linux
systemctl --user start shirabe

launchctl bootout gui/$(id -u)/shirabe           # macOS
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/shirabe.plist
```

What the service has to say is in `journalctl --user -u shirabe` on Linux and in `~/Library/Logs/shirabe.log` on macOS. No text and no key of a job is ever in it.

On macOS a service that was ended by force (`kill -9`) starts again only when you log in or start it by hand.

## The folder

| System | Folder |
| --- | --- |
| Linux | `~/.local/share/shirabe` |
| macOS | `~/Library/Application Support/shirabe` |

It holds the record of all jobs, and later the provider's key. It is open to you alone; if it is open to others, or is a link, shirabe stops and says so. Stop the service before you move the folder.

### Leave it out of the machine's backup

shirabe makes no backup, and `forget` erases a job's texts from this folder. It cannot erase them from a backup of the whole machine, so leave the folder out of it.

- macOS, Time Machine. The mark stays with the folder:

  ```sh
  tmutil addexclusion ~/Library/Application\ Support/shirabe
  tmutil isexcluded ~/Library/Application\ Support/shirabe
  ```

- Linux: add `~/.local/share/shirabe` to what your backup program leaves out, for example `--exclude` of `restic`, `borg` or `rsync`.

A backup that was made before still holds what was in the folder then.

## Mend a damaged job file

Each job is one file, `jobs/<key>.json` in the folder. If one is damaged, the service runs on and says in its log how many it cannot read. The commands that need that job fail. If it is the newest job, every new `ask` fails too, because nobody can say whether that job has ended.

1. Stop the service, as above.
2. Find the file. Put your folder in the first line:

   ```sh
   cd ~/.local/share/shirabe
   desk=$(sed 's/.*"desk":"\([0-9a-f]*\)".*/\1/' record.json)
   for file in jobs/*.json; do
     shirabe show --desk "$desk" --key "$(basename "$file" .json)" 2>&1 >/dev/null |
       grep -Eq 'the file of a job (is damaged|is not|does not)' && echo "$file"
   done
   ```

   It names only files that are damaged themselves. If it names none and `shirabe show` still fails, go by what `show` says: a file that cannot be read for its permissions is not damaged, and a damaged `alive.json` is written anew when the service starts.

3. Put this in place of the file, with its name in the first line:

   ```sh
   file=jobs/THE-KEY.json
   (umask 077; cat > mended) <<'END' && [ ! -d "$file" ] && mv -f mended "$file"
   {"state":"forgotten","taken":true,"worked_seconds":0,"cost":"0.00","cost_final":true}
   END
   ```

   If there is a folder, or a link to one, where the file should be, this changes nothing. Then stop the calling program too, move that thing away with `mv "$file" elsewhere`, and give the commands above again.

   The damaged file stays until the new one takes its place. Do not delete it first: the commands work while the service is stopped, so an `ask` could come in between.

   If you know what the job had cost, write that in place of `0.00`: the caller counts with it.

4. Start the service.

**What this means for the key.** Mended like this, the key stays closed: `show` says `forgotten`, and an `ask` with that key is refused. The job's request and page are gone.

**Do not just delete the file.** That makes the key usable again: shirabe then knows nothing of the job, `show` says `none`, and an `ask` with the same key is taken as a new job, which works and costs a second time.

**A copy of the file from before** can take its place too, while the service is stopped, if it says `done`, `failed`, `cancelled`, `forgotten` or `working`. The key stays closed. One that says `working` ends as `failed`, `interrupted`, and its cost is the one at the time of the copy. If you had told shirabe to forget that job after the copy was made, its texts come back with it, so forget it again.

**Do not put back a copy that says `waiting`.** The job may have worked since then; it would work and cost a second time. Use the line in step 3.

If `record.json` is lost or damaged, or the folder `jobs` is lost, the service stops and makes nothing new in its place. Stop the calling program too before you put anything back, and start it again last.

- **`record.json`**: any copy of this desk's own file will do. The keys are in `jobs`, so none becomes usable again.
- **`jobs`**: a copy will do only if you are sure that no job was asked, cancelled or forgotten after it was made. A key that the copy does not know is usable again: an `ask` with it is taken as a new job and costs a second time.
- After either, and before you start the service, forget each job that says `waiting`; it may have worked since the copy was made. `grep -l '"state":"waiting"' jobs/*.json` names their files, and the command is `shirabe forget --desk D --key K`.

**If you are not sure, begin anew:** move the folder away and start the service. It makes a new desk with a new name. The new desk knows none of the old keys, but every call that still names the old desk is refused.

## Work on it

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --no-fail-fast
```

`shirabe-stand-in` is the same program with a look-up that the tests steer. It is not for use. What each command prints in each state is kept in `tests/fixtures/outputs/`.
