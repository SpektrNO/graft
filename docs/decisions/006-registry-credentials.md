# 006 — Authenticated registry pulls

## Context

[ADR 001](001-oci-registry-pull.md) limited pulls to anonymous bearer tokens. Private images on Docker Hub and other OCI registries need a username and a password or access token. This feature adds those credentials to `oci-core` and to `graft run`.

## Decision

- **Library input.** `PullOptions.credentials` is an `Option<RegistryCredentials>`. `None` keeps the anonymous pull. `oci-core` never reads credentials from the environment or a file.
- **One registry per credential.** `RegistryCredentials::new(host, username, password)` stores the host after the same Docker Hub alias normalization that `ImageRef::parse` applies. Other hosts match exactly, including any port. The host must look like a registry host, and the username cannot contain `:`, which HTTP Basic cannot represent. `pull` fails before any request when the credentials belong to a different registry.
- **Bearer login.** On a `Bearer` challenge, the token request carries `Authorization: Basic <base64(username:password)>`. The registry receives only the resulting bearer token. A later `401` refreshes the token with the same credentials.
- **Direct Basic login.** On a `Basic` challenge, the client stores the Basic header, retries once, and keeps sending it to that registry. Without credentials, a `Basic` challenge remains an error.
- **No fallback.** Rejected credentials fail the pull. The client does not retry anonymously.
- **Transport.** A production pull with credentials uses an HTTPS-only HTTP agent, so redirects cannot downgrade to plain HTTP either. The token realm must be an `https://` URL without user information. Docker Hub credentials go only to `https://auth.docker.io/token`, and a direct `Basic` challenge from Docker Hub is refused. Other registries may advertise an HTTPS realm on another host, as GitLab does.
- **Redirects.** `ureq` is explicitly configured to drop `Authorization` on every redirect. With credentials, a `401` that arrives from a different origin after a redirect is refused, so a CDN cannot name a token service that would receive the password.
- **Test exception.** The test-only `registry_base_url` lifts the HTTPS requirement and the Docker Hub pin, so loopback fake registries can stand in for any host.
- **Errors.** `401` or `403` from the token service with credentials reports rejected credentials. `403` on a manifest or blob is an authentication error. `fetch_blob` checks the response status before hashing the body.
- **CLI input.** `RunContext::from_process()` reads `GRAFT_REGISTRY_USER`, `GRAFT_REGISTRY_PASSWORD`, and `GRAFT_REGISTRY_HOST`, which defaults to `docker.io`. Empty values count as unset. Setting only one of the user and password is an error, reported before the store is opened. `GRAFT_REGISTRY_HOST` alone is ignored. When the image comes from another registry, `graft run` ignores the credentials and pulls anonymously.
- **Redaction.** `RegistryCredentials` has a hand-written `Debug` that hides the password. `TokenResponse` has no `Debug`. A malformed token response produces a fixed error. `Authorization` values are marked sensitive. No `log` backend is installed for `ureq`.
- **Guest isolation of values.** Credentials live only on `RunContext` and `PullOptions`. They are never copied into `RunOptions.env` or `RuntimeSpec.env`. The backend already starts `proot` with a cleared environment.
- **Cache.** A stored image runs without credentials, because a cache hit makes no network request.

## Alternatives considered

- A CLI flag for the password. Rejected: the value would appear in shell history and the process list.
- A stored credentials file. Deferred: it keeps the secret on disk and needs login and logout commands.
- The OAuth2 `POST` token flow and credential helpers. Deferred until a needed registry requires them.
- Applying credentials to every registry. Rejected: an image reference could then send a Docker Hub password elsewhere.
- Allowing only same-host token realms. Rejected: legitimate registries such as GitLab use a separate host.

## Consequences

A mistyped password goes unnoticed while the image is served from the cache. `--pull` checks it.

For registries other than Docker Hub, Graft trusts the chosen registry to name its token service.

The guest runs as the same Android user with `/proc` bound. A guest that inspects other processes could read Graft's environment or memory. Graft is a compatibility shim, so only trusted images should run while credentials are set.

Host tests cover both flows with fake registries. Pulling a real private image is a manual check on a phone.
