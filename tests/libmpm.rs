// SPDX-License-Identifier: GPL-3.0-only
use libmpm::{
    manifest::{Manifest, ResourceRequest},
    resolve::{
        parse_manifest_entry, resolve, resolve_abs_into, Error, Kind, PathBuf, Probe, Resolved,
    },
    MountMode,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct MockProbe {
    dirs: BTreeSet<String>,
    files: BTreeMap<String, String>,
}

impl Probe for MockProbe {
    fn kind(&mut self, path: &str) -> Option<Kind> {
        if self.dirs.contains(path) {
            Some(Kind::Dir)
        } else if self.files.contains_key(path) {
            Some(Kind::File)
        } else {
            None
        }
    }

    fn read_manifest(&mut self, path: &str, out: &mut [u8]) -> Option<usize> {
        let data = self.files.get(path)?.as_bytes();
        let n = data.len().min(out.len());
        out[..n].copy_from_slice(&data[..n]);
        Some(n)
    }
}

#[test]
fn resolves_direct_binary_and_app_directory_and_short_name() {
    let mut probe = MockProbe::default();
    for d in [
        "/apps",
        "/apps/echo",
        "/apps/echo/base",
        "/apps/custom",
        "/apps/custom/base",
    ] {
        probe.dirs.insert(d.into());
    }
    probe
        .files
        .insert("/apps/echo/base/main".into(), "ELF".into());
    probe.files.insert(
        "/apps/custom/base/manifest".into(),
        "name custom\nentry run\n".into(),
    );
    probe
        .files
        .insert("/apps/custom/base/run".into(), "ELF".into());
    probe.files.insert("/tmp/direct".into(), "ELF".into());

    // Direct binary path (both inside an app and standalone).
    assert_eq!(
        resolve(&mut probe, "/apps/echo/base/main", &["/apps"]),
        Ok(Resolved::File("/apps/echo/base/main".into()))
    );
    assert_eq!(
        resolve(&mut probe, "/tmp/direct", &["/apps"]),
        Ok(Resolved::File("/tmp/direct".into()))
    );

    // App directory path resolves to base/main.
    assert_eq!(
        resolve(&mut probe, "/apps/echo", &["/apps"]),
        Ok(Resolved::App {
            app_dir: "/apps/echo".into(),
            base_dir: "/apps/echo/base".into(),
            binary: "/apps/echo/base/main".into(),
        })
    );

    // Short name searches /apps and respects manifest entry.
    assert_eq!(
        resolve(&mut probe, "echo", &["/apps"]).unwrap().binary(),
        "/apps/echo/base/main"
    );
    assert_eq!(
        resolve(&mut probe, "custom", &["/apps"]),
        Ok(Resolved::App {
            app_dir: "/apps/custom".into(),
            base_dir: "/apps/custom/base".into(),
            binary: "/apps/custom/base/run".into(),
        })
    );

    // Zero-alloc resolver for init.
    let mut buf = PathBuf::<128>::new();
    assert_eq!(
        resolve_abs_into(&mut probe, "/apps/echo", &mut buf),
        Ok(true)
    );
    assert_eq!(buf.as_str(), "/apps/echo/base/main");
    assert_eq!(
        resolve_abs_into(&mut probe, "/apps/echo/base/main", &mut buf),
        Ok(false)
    );
    assert_eq!(buf.as_str(), "/apps/echo/base/main");
}

#[test]
fn rejects_missing_binary_and_manifest_path_traversal() {
    assert_eq!(
        parse_manifest_entry("entry ../escape\n"),
        Err(Error::InvalidManifest)
    );
    assert_eq!(
        parse_manifest_entry("entry sub/bin\n"),
        Err(Error::InvalidManifest)
    );
    assert_eq!(
        parse_manifest_entry("entry main extra\n"),
        Err(Error::InvalidManifest)
    );
    assert_eq!(parse_manifest_entry("# comment\nname app\n"), Ok(None));

    let mut probe = MockProbe::default();
    probe.dirs.insert("/apps/broken".into());
    assert_eq!(
        resolve(&mut probe, "/apps/broken", &["/apps"]),
        Err(Error::InvalidApp)
    );
    assert_eq!(
        resolve(&mut probe, "/apps/missing", &["/apps"]),
        Err(Error::NotFound)
    );
    assert_eq!(resolve(&mut probe, ".", &["/apps"]), Err(Error::NotFound));
    assert_eq!(resolve(&mut probe, "..", &["/apps"]), Err(Error::NotFound));

    // Oversized manifests (> 512 bytes) must be rejected instead of silently truncated.
    probe.dirs.insert("/apps/huge".into());
    probe.dirs.insert("/apps/huge/base".into());
    probe
        .files
        .insert("/apps/huge/base/main".into(), "ELF".into());
    probe.files.insert(
        "/apps/huge/base/manifest".into(),
        format!("{}entry main\n", "#".repeat(512)),
    );
    assert_eq!(
        resolve(&mut probe, "/apps/huge", &["/apps"]),
        Err(Error::InvalidManifest)
    );
}

#[test]
fn parses_full_manifest_and_validates_requests() {
    let text = "\
# sample app manifest
name Browser
id org.mountyos.browser
version 0.0.1
arch x86_64
entry main
request /srv/log w=1
optional /srv/notify w=0
request /tmp ram
";
    let m = Manifest::parse(text).unwrap();
    assert_eq!(m.name, Some("Browser"));
    assert_eq!(m.id, Some("org.mountyos.browser"));
    assert_eq!(m.version, Some("0.0.1"));
    assert_eq!(m.arch, Some("x86_64"));
    assert_eq!(m.entry, "main");
    let reqs: Vec<_> = m.requests().collect();
    assert_eq!(
        reqs,
        vec![
            ResourceRequest {
                path: "/srv/log",
                mode: MountMode::Write,
                optional: false,
            },
            ResourceRequest {
                path: "/srv/notify",
                mode: MountMode::Read,
                optional: true,
            },
            ResourceRequest {
                path: "/tmp",
                mode: MountMode::Ram,
                optional: false,
            },
        ]
    );

    assert_eq!(
        Manifest::parse("request relative/path w=0"),
        Err(Error::InvalidManifest)
    );
    assert_eq!(
        Manifest::parse("request /srv/../cfg w=0"),
        Err(Error::InvalidManifest)
    );
    assert_eq!(
        Manifest::parse("request /srv/log badmode"),
        Err(Error::InvalidManifest)
    );
    assert_eq!(
        Manifest::parse("entry ../escape"),
        Err(Error::InvalidManifest)
    );
}
