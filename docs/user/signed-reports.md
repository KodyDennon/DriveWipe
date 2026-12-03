# Signed Reports

Every wipe writes a JSON report, and DriveWipe signs it with Ed25519. A
signature shows two things: the report has not been edited since it was
written, and which key wrote it. Whether that key belongs to someone you trust
is for you to decide, which is what `--trusted-key` is for.

## Checking a report

```bash
drivewipe verify-report --input report.json
```

This prints the signing key's ID and the wipe's outcome, or fails if the report
was edited or is unsigned. To require that your own organisation signed it:

```bash
drivewipe verify-report --input report.json --trusted-key 1a2b3c4d5e6f7a8b
```

`--trusted-key` takes a key ID or a full public key, and can be repeated.

`drivewipe report --format pdf` refuses to print a certificate from a report
that fails verification. The certificate shows the key that signed the report;
the signature covers the JSON, not the PDF, so keep the JSON as the record.

## Signing keys

Each installation creates its own key the first time it writes a report, in
the user's local data directory (`report-signing.key`, readable only by its
owner). To see it:

```bash
drivewipe signing-key
```

Give the key ID to whoever checks your reports.

To have every machine in an organisation sign with one key, create a key file
(the 32-byte Ed25519 seed as 64 hex digits) and point `DRIVEWIPE_SIGNING_KEY`
at it on each machine:

```bash
python3 -c "import secrets; print(secrets.token_hex(32))" > org-signing.key
chmod 600 org-signing.key
export DRIVEWIPE_SIGNING_KEY=/secure/path/org-signing.key
```

Anyone holding the key file can sign reports in your name; store it as you
would any other private key. If no key can be loaded, DriveWipe still writes
the report, unsigned, and logs why: losing the record of a wipe would be worse
than an unsigned one.

## Format, for other verifiers

Reports from format version 1.2 carry a `signature` object:

```json
"signature": {
  "algorithm": "ed25519",
  "public_key": "<32-byte public key, hex>",
  "key_id": "<first 8 bytes of SHA-256 of the public key, hex>",
  "signature": "<64-byte Ed25519 signature, hex>"
}
```

The signature covers the report's canonical form:

1. Parse the report as JSON and remove the top-level `signature` member.
2. Serialize what is left with no whitespace, object members sorted by key
   (by UTF-8 bytes, at every level), arrays in order, strings with JSON's
   standard escaping, and numbers in their shortest form that parses back to
   the same value.
3. Verify the Ed25519 signature over those bytes with `public_key`, and check
   that `key_id` matches it.

This is the shape of RFC 8785 canonical JSON. The check covers the document as
written, so a report carrying fields your tool does not know still verifies,
and an edit to any field, known or not, fails.
