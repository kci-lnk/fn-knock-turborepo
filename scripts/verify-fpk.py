#!/usr/bin/env python3
"""Verify the complete fnpack v1 signed inventory against a trusted certificate."""

import argparse
import base64
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import subprocess
import tarfile
import tempfile


METADATA = {"META-INF/" + name for name in (
    "checksums.json", "developer.crt", "signature.json",
)}


def openssl(*args, data):
    return subprocess.run(
        ["openssl", *args], input=data, stdout=subprocess.PIPE, check=True,
    ).stdout


def der_certificate(pem):
    return openssl("x509", "-outform", "DER", data=pem)


def verify(package, trusted_fingerprint, app, platform, version):
    seen = set()
    payload = {}
    metadata = {}
    manifest = None
    with tarfile.open(package, "r|gz") as archive:
        for member in archive:
            name = member.name
            if (not name or PurePosixPath(name).as_posix() != name
                    or name.startswith("/") or ".." in name.split("/") or name in seen):
                raise ValueError(f"noncanonical or duplicate FPK member: {name}")
            seen.add(name)
            if name in METADATA or name == "manifest":
                if not member.isfile() or member.size > 1024 * 1024:
                    raise ValueError(f"invalid FPK metadata: {name}")
                data = archive.extractfile(member).read()
                if name in METADATA:
                    metadata[name] = data
                    continue
                manifest = data.decode("utf-8")
                payload[name] = hashlib.sha256(data).hexdigest()
            elif member.isfile():
                digest = hashlib.sha256()
                with archive.extractfile(member) as stream:
                    for block in iter(lambda: stream.read(1024 * 1024), b""):
                        digest.update(block)
                payload[name] = digest.hexdigest()
            elif not member.isdir():
                raise ValueError(f"unsupported FPK archive member: {name}")

    if metadata.keys() != METADATA or manifest is None:
        raise ValueError("missing FPK signature metadata or manifest")
    cert = metadata["META-INF/developer.crt"]
    fingerprint = hashlib.sha256(der_certificate(cert)).hexdigest()
    if fingerprint != trusted_fingerprint:
        raise ValueError("FPK signer differs from the trusted certificate")
    openssl("x509", "-noout", "-checkend", "0", data=cert)
    signature = json.loads(metadata["META-INF/signature.json"])
    if (signature["version"] != 1 or signature["algorithm"] != "RSA-SHA256"
            or signature["certificate_sha256"] != fingerprint):
        raise ValueError("invalid fnpack v1 signature metadata")

    index = metadata["META-INF/checksums.json"]
    signed_data = b"FNPACK-SIGNATURE-V1\n" + fingerprint.encode("ascii") + b"\n" + index
    with tempfile.TemporaryDirectory(prefix="fpk-verify-") as directory:
        public_key = Path(directory, "public.pem")
        public_key.write_bytes(openssl("x509", "-pubkey", "-noout", data=cert))
        signature_file = Path(directory, "signature.bin")
        signature_file.write_bytes(base64.b64decode(signature["signature"], validate=True))
        openssl("dgst", "-sha256", "-verify", str(public_key),
                "-signature", str(signature_file), data=signed_data)

    checksums = json.loads(index)
    if checksums["version"] != 1 or checksums["hash"] != "sha256":
        raise ValueError("unsupported FPK checksum manifest")
    for entry in checksums["files"]:
        name = entry["path"]
        if name not in payload or payload.pop(name) != entry["sha256"]:
            raise ValueError(f"signed FPK file mismatch: {name}")
    if payload:
        raise ValueError(f"unsigned files in FPK: {', '.join(sorted(payload))}")

    for field, expected in (("appname", app), ("platform", platform), ("version", version)):
        if expected is not None:
            values = re.findall(rf"^{field}[ \t]*=[ \t]*(.*)$", manifest, re.MULTILINE)
            if [value.strip() for value in values] != [expected]:
                raise ValueError(f"unexpected FPK {field}, expected {expected}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    trust = parser.add_mutually_exclusive_group(required=True)
    trust.add_argument("--cert", type=Path)
    trust.add_argument("--fingerprint")
    parser.add_argument("--app")
    parser.add_argument("--platform")
    parser.add_argument("--version")
    parser.add_argument("package", type=Path)
    args = parser.parse_args()
    try:
        fingerprint = (hashlib.sha256(der_certificate(args.cert.read_bytes())).hexdigest()
                       if args.cert else args.fingerprint.replace(":", "").lower())
        if not re.fullmatch(r"[0-9a-f]{64}", fingerprint):
            raise ValueError("invalid trusted certificate SHA-256 fingerprint")
        verify(args.package, fingerprint, args.app, args.platform, args.version)
    except (ValueError, OSError, TypeError, KeyError, tarfile.TarError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"FPK verification failed for {args.package}: {error}\n")
    print(f"Verified FPK: {args.package}")


if __name__ == "__main__":
    main()
