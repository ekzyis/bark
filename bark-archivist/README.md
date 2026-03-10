# bark-archivist

Download, cache, and manage ark release binaries for backward compatibility
testing. Supports both published GitLab releases and locally built binaries.

## Quick start

Install from the workspace root:

```bash
cargo install --path bark-archivist
```

Fetch a release and run it:

```bash
# Download a binary (cached for future use)
bark-archivist fetch bark-0.1.0-beta.8

# Fetch and execute in one step
bark-archivist run bark-0.1.0-beta.8 -- --help
```

## Commands

### `fetch`

Download binaries matching a name or glob pattern and print their paths.
The name is matched against the full name (`{binary}-{name}`, e.g.
`bark-0.1.0-beta.8`). Glob patterns with `*` are supported.

```bash
# Fetch a single binary
bark-archivist fetch bark-0.1.0-beta.8

# Fetch all bark binaries using a glob
bark-archivist fetch 'bark-*'

# Override target architecture
bark-archivist fetch --arch linux-x86_64 bark-0.1.0-beta.8
```

### `run`

Fetch (if needed) and execute a binary. Everything after `--` is passed to the
binary.

```bash
bark-archivist run bark-0.1.0-beta.8 -- balance
```

### `env`

Print shell aliases for all registered binaries. This lets you call versioned
binaries directly by name:

```bash
eval "$(bark-archivist env)"

# Now these work as commands
bark-0.1.0-beta.8 --help
barkd-0.1.0-beta.8 --help
```

### `clean`

Remove all cached data (binaries and manifests):

```bash
bark-archivist clean
```

### `manifest`

A manifest is a TOML file listing binary entries with their name, architecture,
sha256 hash, and optional download URL. A built-in `default` manifest ships
with the binary and contains all known releases. You can verify this with
`manifest list`, which will show `default` in the output.

```bash
bark-archivist manifest list
```

You can create additional manifests and add entries to them.

```bash
bark-archivist manifest create releases
```

Wherever a manifest is accepted, you can refer to it by name (e.g. `releases`)
or by path (e.g. `--manifest-path ./my-manifest.toml`). The two forms are
mutually exclusive.

#### `manifest add`

There are three ways to add entries to a manifest. The manifest is specified as
a positional argument (by name) or with `--manifest-path`.

**Local binary** — register a locally built binary into a manifest. The binary
name is inferred from the filename and architecture is detected automatically.
For example, to add a local build to the `dev` manifest:

```bash
# Adds ./target/release/bark to the dev manifest as bark-my_branch
bark-archivist manifest add dev local --name my_branch target/release/bark
```

**GitLab release** — import entries from GitLab release tags. Downloads each
asset to compute its sha256. The tag argument supports globs.

```bash
# Imports all binaries from the bark-0.8.0 release into the releases manifest
bark-archivist manifest add releases gitlab bark-0.8.0

# Imports all bark-* releases into the releases manifest
bark-archivist manifest add releases gitlab 'bark-*'
```

**Manual** — full control over every field. Requires either `--path` (local
file, sha256 computed automatically) or `--url`.

```bash
# Adds ./target/release/bark to the dev manifest as bark-my_branch
bark-archivist manifest add dev manual \
  --binary bark --name my_branch --path target/release/bark
```

#### `manifest show`

Show manifest entries as JSON. All flags are optional filters.

```bash
# Show everything
bark-archivist manifest show

# Filter by manifest, name, architecture, or binary
bark-archivist manifest show --manifest releases
bark-archivist manifest show --name 0.1.0-beta.8
bark-archivist manifest show --binary bark --current-arch
```

#### `manifest remove`

```bash
# Remove all entries for a name
bark-archivist manifest remove --manifest releases --name 0.1.0-beta.8

# Remove a specific binary and architecture
bark-archivist manifest remove --manifest releases --name 0.1.0-beta.8 \
  --binary bark --arch linux-x86_64
```

#### `manifest prune`

Remove manifest entries that are not cached locally, and remove cached binaries
that are not referenced by any manifest:

```bash
bark-archivist manifest prune
```

## Configuration

| Flag | Env var | Default |
|------|---------|---------|
| `--dir` | `BARK_ARCHIVIST_DIR` | `~/.cache/bark-archivist` |

Manifests live under `$dir/manifests/`. The built-in "default" manifest ships
with the binary and contains all known releases.

Binaries are cached under `$dir/bins/{sha256}/{binary}`. Downloads use atomic
temp files, so it's safe to run multiple instances concurrently.
