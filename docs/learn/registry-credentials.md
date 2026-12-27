# Registry credentials

## What this feature is

A private image can be pulled only by someone who logs in to its registry. Graft accepts a username and a password, uses them during the pull, and keeps them out of its output, its store, and the guest’s environment. Without credentials, the pull stays anonymous, as described in [OCI registry pull](oci-registry-pull.md).

## Where it lives

| Item | Location |
| --- | --- |
| Library | `crates/oci-core/src/registry.rs`: `RegistryCredentials`, `PullOptions.credentials`, `RegistryClient` |
| CLI | `crates/cli/src/run.rs`: `credentials_from_env` and `RunContext.credentials` |
| Decisions | [docs/decisions/006-registry-credentials.md](../decisions/006-registry-credentials.md) |
| Tests | `crates/oci-core/tests/pull.rs`, the unit tests in `run.rs`, and `crates/cli/tests/run.rs` |
| Runs on | A Linux host with fake registries. A real private pull needs a registry account. |

## Concepts

### HTTP Basic

HTTP Basic puts `username:password` through Base64 and sends it in a header:

```text
Authorization: Basic YWxpY2U6czNjcmV0
```

Base64 is an encoding. Anyone who sees the header can decode it, so the header is as secret as the password and must travel over HTTPS. The receiver splits the decoded text at the first `:`. A password may contain `:`, but a username may not.

### Two ways a registry asks for a login

A registry answers an unauthenticated request with `401 Unauthorized` and a `WWW-Authenticate` challenge.

**Bearer token service.** Docker Hub, GitHub, GitLab, and Quay use this flow.

1. The client requests the manifest and gets `401` with `Bearer realm="https://auth.docker.io/token",service="registry.docker.io",scope="repository:alice/app:pull"`.
2. The client requests `https://auth.docker.io/token?service=...&scope=...` with the Basic header.
3. The token service returns JSON with a `token` or `access_token`.
4. The client repeats the manifest request with `Authorization: Bearer <token>`.

The password reaches only the token service. The registry sees a short-lived token. If that token expires during a long pull, the next `401` starts the same exchange again.

**Direct Basic.** Self-hosted registries with an htpasswd file often send `Basic realm="Registry Realm"`. The client repeats the request with the Basic header and sends it on every later request to that registry.

### Where the password may go

`RegistryCredentials` belongs to one registry host. `graft run` reads that host from `GRAFT_REGISTRY_HOST`, which defaults to `docker.io`. If the image comes from another registry, Graft ignores the credentials. `oci-core` itself refuses a mismatch, so a library caller cannot send them to the wrong place by accident.

In production, credentials travel only over HTTPS. Docker Hub credentials go only to `https://auth.docker.io/token`. For other registries, Graft accepts the HTTPS realm the registry advertises, which may be on another host.

Blob downloads often redirect to a storage service. Graft drops `Authorization` on every redirect. It also refuses a challenge that comes from another origin after a redirect, because that server was not the registry the user chose.

### Rust: keeping a secret inside a type

`RegistryCredentials` has private fields and a constructor that returns `Result`. Code outside `registry.rs` cannot build an invalid value or read the password back.

`#[derive(Debug)]` prints every field. Because `PullOptions` derives `Debug`, `RegistryCredentials` implements `Debug` by hand and prints `<redacted>` in place of the password.

Errors can leak too. A `serde_json` type error may quote the value it failed to read, so the token parser discards that error with `map_err(|_| ...)` and reports a fixed message.

### Rust: reading the environment in a testable way

`credentials_from_env` takes a lookup closure. `RunContext::from_process()` passes `std::env::var_os`, and tests pass a closure over a small table. Tests therefore never change the process environment, which other test threads share.

The result is stored as `Result<Option<RegistryCredentials>, String>`. `Ok(None)` means anonymous, `Ok(Some(_))` means credentials are present, and `Err` holds a configuration problem until `execute` reports it.

### Processes and environment variables

A child process inherits its parent’s environment unless the parent clears it. `backend-proot` calls `env_clear()` before starting `proot`, and the guest runs under `env -i` with only `RuntimeSpec.env`. Credentials stay on `RunContext` and `PullOptions`.

Clearing the environment does not hide the parent. The guest runs as the same Android user and can see `/proc`, so a determined guest could read Graft’s environment. Graft is a compatibility shim.

## Examples you can run on a Linux host

### Encode and decode a Basic header

```bash
printf 'alice:s3cret' | base64
printf 'YWxpY2U6czNjcmV0' | base64 -d; echo
```

### Watch a token service reject a login

This needs network access. The credentials are made up.

```bash
curl -s -o /dev/null -w '%{http_code}\n' -u nobody-example:invalid \
  'https://auth.docker.io/token?service=registry.docker.io&scope=repository:library/alpine:pull'
```

Docker Hub answers `401`. Graft reports that as rejected credentials.

### A redacted type and an injected environment

Save this as `credentials.rs` in a temporary directory.

```rust
use std::fmt;

struct Credentials {
    host: String,
    user: String,
    password: String,
}

impl Credentials {
    fn new(host: &str, user: &str, password: &str) -> Result<Self, String> {
        if user.contains(':') {
            return Err("username cannot contain ':'".into());
        }
        let host = match host {
            "docker.io" | "index.docker.io" => "registry-1.docker.io",
            other => other,
        };
        Ok(Self {
            host: host.into(),
            user: user.into(),
            password: password.into(),
        })
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("host", &self.host)
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .finish()
    }
}

fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Option<Credentials>, String> {
    match (lookup("USER"), lookup("PASSWORD")) {
        (None, None) => Ok(None),
        (Some(user), Some(password)) => {
            let host = lookup("HOST").unwrap_or_else(|| "docker.io".into());
            Credentials::new(&host, &user, &password).map(Some)
        }
        _ => Err("set both USER and PASSWORD".into()),
    }
}

fn main() {
    let table = [("USER", "alice"), ("PASSWORD", "s3cret")];
    let lookup = |name: &str| {
        table
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    };
    let credentials = from_env(lookup).unwrap().unwrap();
    println!("{credentials:?}");
    println!("password length {}", credentials.password.len());
    println!("{:?}", from_env(|name| (name == "USER").then(|| "alice".into())));
}
```

```bash
rustc credentials.rs && ./credentials
```

### Run Graft’s tests

```bash
cargo test -p oci-core --test pull
cargo test -p graft credentials
```

## Exercises

### 1. Follow the password

During a Docker Hub pull with credentials, which server receives the password, and what does `registry-1.docker.io` receive?

**Check.** `auth.docker.io` receives the password in a Basic header. `registry-1.docker.io` receives only `Authorization: Bearer <token>`.

### 2. Why HTTPS?

Explain why a Basic header over plain HTTP exposes the password.

**Check.** Base64 can be decoded by anyone who reads the request.

### 3. Match the registry

`GRAFT_REGISTRY_USER` and `GRAFT_REGISTRY_PASSWORD` are set and `GRAFT_REGISTRY_HOST` is not. What happens for `alice/app` and for `ghcr.io/alice/app`?

**Check.** `alice/app` is on Docker Hub, so the credentials are used. `ghcr.io/alice/app` is pulled anonymously. Set `GRAFT_REGISTRY_HOST=ghcr.io` to log in there.

### 4. See a leak

Replace the hand-written `Debug` in `credentials.rs` with `#[derive(Debug)]` and run it again. Then restore it.

**Check.** The derived output contains `s3cret`.

### 5. Rejected login

Why does Graft stop when the token service rejects the credentials, even for a public image?

**Check.** A silent anonymous retry would hide a wrong password and make the outcome depend on whether the image happens to be public.

### 6. Redirects

A blob request is redirected to a storage service. Which header is removed, and which test checks it?

**Check.** `Authorization`. `bearer_login_sends_credentials_only_to_the_token_service` and `basic_login_keeps_sending_the_header_to_the_registry` in `crates/oci-core/tests/pull.rs` check that the `/cdn/` request has none.

### 7. Extend the example

Add a function `for_registry(credentials: Option<Credentials>, registry: &str) -> Option<Credentials>` that keeps the credentials only when the hosts match.

**Check.** `credentials.filter(|c| c.host == registry)` does it. `execute` in `crates/cli/src/run.rs` uses the same `filter`.

### 8. Cached images

You pulled a private image yesterday. Today you run it with a wrong password. What happens, and how do you check the password?

**Check.** The stored image runs without a network request. `graft run --pull` contacts the registry and fails on the wrong password.

### 9. Keep it from the guest

Find where `backend-proot` stops host variables from reaching `proot`. What could still read them from inside the guest?

**Check.** `env_clear()` in `crates/backend-proot/src/lib.rs`. A guest running as the same user could inspect Graft’s process through `/proc`.

### 10. Pull a private image on a phone

**Needs an Android phone** and a private `linux/arm64` image you can access. Use a read-only access token.

```bash
cargo build -p graft
export GRAFT_REGISTRY_USER=your-docker-id
read -rs GRAFT_REGISTRY_PASSWORD && export GRAFT_REGISTRY_PASSWORD
./target/debug/graft run your-docker-id/private-app:latest env
unset GRAFT_REGISTRY_USER GRAFT_REGISTRY_PASSWORD
```

**Check.** The image runs, and its `env` output contains no `GRAFT_REGISTRY_` variables.
