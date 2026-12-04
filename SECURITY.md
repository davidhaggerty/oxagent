# Security

OxAgent is a personal project, published as-is under the
[OxAgent Public License 1.0.0](LICENSE) (OxPL-1.0), source-available and not
open source, with no warranty. Its security controls aim to:

- Keep the local server on this machine by default and require credentials for
  app access. Each paired device gets its own revocable credential.
- Keep provider keys separate from project files and chat history. Hosted
  providers still receive the prompts and project content you send them.
- Limit what the agent can change through workspace boundaries, command
  approvals, and command sandboxing on macOS and Linux. Windows does not have
  the same filesystem sandbox. **Full Access** runs commands without that
  sandbox and relaxes approvals; use it only when you trust the work.

**Experimental phone pairing:** Use it only with devices you control, over
HTTPS on a trusted local network or private VPN. Don't expose the gateway to
the public internet. A phone can read sessions and send messages, and its
browser stores the credential. If you lose a device or suspect its credential
was copied, use **Kick** in **Pair a Device**; **Rotate Master Token…** doesn't revoke
paired phones. The pairing controls are not a guarantee against compromise.

See [privacy and access controls](docs/advanced-usage.md#privacy-and-access)
for platform differences and [pairing and network access](docs/advanced-usage.md#pairing-and-network-access)
for setup and revocation.

If you prefer to share a security issue privately, use GitHub's **Report a
vulnerability** form on this repository's **Security** tab, if enabled. Reports
are welcome; there is no commitment to respond or fix. Issues may go unread,
untriaged, or unfixed. Please omit credentials and private project data.
