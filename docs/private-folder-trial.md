# Private folder trial

The riskiest guess of [design.md](design.md), "Memory and privacy": every person has an encrypted folder and key, opened only for that person's processes, with the search running inside and seeing plain text, index and vectors in the same folder. Tried with two invented people, alice and bob, on a throwaway GitHub runner (Ubuntu 24.04, kernel 6.8), never on our servers.

- Script: [trial/private-folder/run.sh](../trial/private-folder/run.sh) (`sudo run.sh on DIR`, `sudo run.sh off DIR`).
- Job: [.github/workflows/private-folder-trial.yml](../.github/workflows/private-folder-trial.yml). It runs the trial with separation on (every check must pass), then the same checks with separation switched off (plain folder, normal permissions, GrepMesh on the shared loopback), which must fail. The job is green only when both hold. `workflow_dispatch` with `separation: off` runs only the switched-off trial and goes red.
- Figures below come from run 52671917753 on PR #2; the earlier runs gave figures within ±40%.

## The setup

| Part | Choice |
|---|---|
| Shared disk | a 3 GiB ext4 loop image, standing in for the server disk |
| Folder | gocryptfs 2.7.0 (static binary, checksum pinned), ciphertext at `disk/vault/<person>/cipher`, mode 700, owned by the person |
| Key | 32 random bytes per person, made on a tmpfs (`/dev/shm`), mode 600, owned by the person; never printed, never on the disk, never committed |
| Opening | `gocryptfs` started as the person, without `allow_other`: the kernel lets only that uid into the open folder, root included |
| Search | ripgrep as the person; the public GrepMesh 0.2.35 as the person, `HOME`, XDG dirs and `TMPDIR` inside the folder, in a network namespace of its own |
| Index and vectors | a word index (`words.json`) and hashed 128-dim vectors (`vectors.f32`) written inside the folder; GrepMesh keeps its SQLite index in `$HOME/.cache/grepmesh`, so inside the folder too |
| Secret words | random per run, kept only in the script's memory and passed on stdin, never in a command line (sudo logs command lines, and the outside search reads the logs) |

## Results

| Question | Result, separation on | Separation off |
|---|---|---|
| A search as alice finds alice's word | ripgrep: 2 files (the note and the index); her word index names the note; GrepMesh over MCP finds it on the first try | same |
| A search as bob finds nothing of alice | ripgrep as bob over alice's open folder and her ciphertext: 0 files (Permission denied); bob's own folder: 0 files of alice, his own word found | 8 files |
| GrepMesh of alice asked by bob | connection refused: alice's GrepMesh listens in her own network namespace | bob gets alice's hits |
| A common search outside | root ripgrep over the disk, `/home`, `/root`, `/tmp`, `/var/tmp`, `/var/log`, `/dev/shm`, `/srv`: 0 files. Root listing alice's open folder: Permission denied | 36 files |
| A copy of the disk | raw copy of the disk image taken while both folders were open: 0 matching lines (content and file name) | 12 lines |
| A backup | tar of all vault folders (1.7 MiB): 0 matching lines | 9 lines |
| Nothing written outside | files GrepMesh of alice wrote outside her folder: none | n/a |
| Crash | 1000 files written and synced, then a writer running, then `kill -9` of alice's gocryptfs: the folder answers "Transport endpoint is not connected" to alice and root, so it is closed. `gocryptfs -fsck`: clean. After reopening all 1000 files match their hashes; 1430 files of the interrupted writer are present | the folder stays readable: fail |
| Restart | everything unmounted, the disk detached and attached again: the folder stays closed until the key is given, root ripgrep over the disk finds 0 files; after reopening all files match | 9 files on the disk |
| Swap | 0 matching lines in `/swapfile` (not a check: an open folder's memory may reach swap under pressure) | — |

### Size and speed of 10,000 small files

10,000 files of 200 to 4,000 bytes, 21.2 MB in total, 100 per directory, on the same disk. All operations as alice; "cold" means after dropping the page cache.

| | Plain folder | Encrypted folder | Ratio |
|---|---|---|---|
| Copy in and sync | 2.49 s | 4.90 s | ×2.0 |
| ripgrep, cold | 0.87 s | 1.38 s | ×1.6 |
| ripgrep, warm | 0.04 s | 0.68 s | ×17 |
| Read every file, cold | 1.50 s | 3.41 s | ×2.3 |
| Disk used | 40,404 KiB | 40,808 KiB | +1% |
| Bytes stored | 21,158,597 | 21,660,213 | +2.4% (18-byte header and 32 bytes per 4 KiB block per file) |

The warm search is the one an agent feels: 0.7 s for 10,000 files is inside the two seconds of design.md, but each warm pass costs real FUSE round trips while the plain folder answers from the page cache. GrepMesh's own index lives in the folder, so its indexed search avoids this; its speed on 10,000 files was not measured.

### FUSE in a container (stand-in for a K3s pod)

Docker on the runner, same defaults as a pod (seccomp, AppArmor `docker-default`, no extra capabilities), mounting gocryptfs as root inside:

| Rights given | Result |
|---|---|
| none | fails: `fusermount exited with code 256` |
| `--device /dev/fuse` | fails |
| `--device /dev/fuse --cap-add SYS_ADMIN` | fails (AppArmor forbids mount) |
| `--device /dev/fuse --cap-add SYS_ADMIN --security-opt apparmor=unconfined` | mounts |
| `--privileged` | mounts |

So a pod needs `/dev/fuse` (a device plugin or a hostPath char device), `CAP_SYS_ADMIN` and AppArmor unconfined for the mount. Ways round, best first:

1. **A pod per person with the mount in a small privileged init or sidecar container** and `mountPropagation: Bidirectional` into an `emptyDir`; the search container stays unprivileged and runs as the person's uid. The pod also gives the network namespace this trial had to make by hand.
2. **A user-namespaced pod** (`hostUsers: false`): FUSE mounts are allowed inside one's own user namespace with `/dev/fuse` and no host `CAP_SYS_ADMIN`. Not tried.
3. **fscrypt** (kernel encryption on ext4 or f2fs): no FUSE and no special rights for v2 policies, but once unlocked the files are guarded only by normal permissions, so root and any process of the same uid read them, and the node disk must have the `encrypt` feature. Not tried.

## Why gocryptfs

- It encrypts file by file, names included, so ordinary backups and copies of the ciphertext work and stay closed (shown above); the cost was 1–2% of space.
- The person mounts it without root; FUSE without `allow_other` keeps out every other uid, root included, which is exactly "opened only for that person's processes".
- A crash closes the folder instead of leaving it open, and `-fsck` checks it (shown above).
- One static binary, an outside security audit (2017), years of use.

Against it: file count, sizes and directory shape are visible in the ciphertext; FUSE costs ×1.6–17 on searches; a pod needs mount rights. CryFS hides sizes and shape but is slower and stores more; fscrypt is faster but root sees an unlocked folder; LUKS per person needs root and a fixed-size image per person.

## Findings to carry into the build

- **A search service on TCP loopback is open to every user of the machine.** GrepMesh binds `127.0.0.1:9419`; without a network namespace bob asked alice's GrepMesh and got her hits. Each person's search must run in its own pod or network namespace, or listen on a socket only that person can open.
- **GrepMesh writes its index to `$HOME/.cache`.** `HOME`, the XDG dirs and `TMPDIR` must point into the open folder, otherwise the index of private text lands in plain text outside.
- **Secret text in command lines leaks to the system log** (sudo, audit). Queries go to the search on stdin or over the socket, never as arguments.
- **The key must not sit on the disk.** Here it lived on a tmpfs; after a restart the folder is closed until somebody gives the key. On the installed server the administrator gives it: the key is kept off the server, lives only in RAM and is given again after a restart of the machine ([sign-in.md](sign-in.md#private-vaults)).
- **Swap and process memory**: an open folder's plain text lives in the memory of gocryptfs and of the search. Root can read process memory on purpose, as design.md already says. Swap had no hits here but should be encrypted or off on the node.
- **A dead FUSE mount fools `mountpoint(1)`**: after a crash use the mount table (`/proc/mounts`) to see it and unmount it.

## Not tried

A real K3s pod; user-namespaced pods; fscrypt and CryFS side by side; GrepMesh speed on 10,000 files; vectors from a real model (the trial uses hashed word vectors; only their place matters here); a shared group folder; reading process memory as root.

## Recommendation

Build on it: gocryptfs per person, opened by that person's process, with GrepMesh inside, its `HOME` and temp in the folder. In K3s run one pod per person: a small privileged container makes the mount (rights from the table above), GrepMesh and the agent run unprivileged as the person's uid in the same pod, whose network namespace keeps GrepMesh to that person. Keep the keys off the disk and give them to the pod at sign-in. Try user-namespaced pods next to drop the privileged container.
