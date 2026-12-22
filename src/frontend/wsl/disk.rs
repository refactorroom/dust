use super::{
    inventory::{self, Distro, Registration},
    storage::Sample,
};
use anyhow::{ensure, Result};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Binding {
    pub name: String,
    pub registration_id: String,
    pub path: String,
    pub sid: String,
    pub volume_id: String,
    pub file_id: u128,
    pub disk_type: String,
}

#[derive(Clone, Debug)]
pub(super) struct Observation {
    pub name: String,
    pub state: String,
    pub volume: String,
    pub sample: Option<Sample>,
    pub binding: Option<Binding>,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
}

struct Probe {
    path: String,
    volume: String,
    sample: Sample,
    after_id: u128,
    sid: Option<String>,
    dynamic: Option<bool>,
    attached: Option<bool>,
}

trait Observer {
    fn probe(&mut self, path: &str) -> Result<Probe>;
}

fn check_component(reparse: bool, directory: bool, ancestor: bool) -> Result<()> {
    ensure!(!reparse && directory == ancestor, "Unsupported disk path");
    Ok(())
}

fn local_path(path: &str) -> Result<&str> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    ensure!(
        path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && path.get(1..3) == Some(r":\")
            && path.to_ascii_lowercase().ends_with(".vhdx")
            && path[3..].split('\\').all(|part| !part.is_empty()
                && !part.ends_with([' ', '.'])
                && !part.contains(['/', ':', '\0'])),
        "Unsupported disk path"
    );
    Ok(path)
}

fn allocation(sparse_or_compressed: bool, allocated: i64, compressed: Option<i64>) -> Option<u64> {
    u64::try_from(if sparse_or_compressed {
        compressed?
    } else {
        allocated
    })
    .ok()
}

fn mount_label(folder: &str, paths: &[String]) -> Result<String> {
    ensure!(
        paths.iter().any(|p| p.eq_ignore_ascii_case(folder)),
        "Unverified volume mount"
    );
    Ok(paths
        .iter()
        .find(|p| p.len() == 3 && p.ends_with(r":\"))
        .map_or(folder, String::as_str)
        .trim_end_matches('\\')
        .to_owned())
}

fn observe(
    ds: &[Distro],
    regs: &[Registration],
    name: Option<&str>,
    host: &mut impl Observer,
) -> Result<Vec<Observation>> {
    if let Some(name) = name {
        inventory::select(ds, name)?;
    }
    if ds.is_empty() {
        return Ok(Vec::new());
    }
    // Include excluded owners even for a single requested distribution.
    let probes: Vec<_> = regs
        .iter()
        .map(|r| -> Result<Option<Probe>> {
            let Some(path) = r.path.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))? else {
                return Ok(None);
            };
            let p = host.probe(local_path(path)?)?;
            ensure!(
                p.sample.file_id == p.after_id,
                "Disk identity changed during sampling"
            );
            Ok(Some(p))
        })
        .collect();
    let incomplete = probes.iter().any(Result::is_err)
        || regs.iter().any(|r| {
            matches!(r.path, Ok(None))
                && regs
                    .iter()
                    .filter(|other| other.name.eq_ignore_ascii_case(&r.name))
                    .count()
                    != 1
        })
        || regs.iter().any(|r| r.name.is_empty())
        || ds.iter().any(|d| !regs.iter().any(|r| r.name == d.name));
    let mut rows = Vec::new();
    for d in ds.iter().filter(|d| name.is_none_or(|n| n == d.name)) {
        let mut row = Observation {
            name: d.name.clone(),
            state: if d.running { "running" } else { "stopped" }.into(),
            volume: String::new(),
            sample: None,
            binding: None,
            blockers: Vec::new(),
            warnings: Vec::new(),
        };
        let mut matches = regs
            .iter()
            .enumerate()
            .filter(|(_, r)| r.name.eq_ignore_ascii_case(&d.name));
        if let (Some((idx, r)), None) = (matches.next(), matches.next()) {
            if r.name != d.name {
                row.blockers.push("registration_unknown".into());
            } else if let Ok(Some(p)) = &probes[idx] {
                let sample = &p.sample;
                row.volume.clone_from(&p.volume);
                row.sample = Some(sample.clone());
                if sample.allocated_bytes.is_none() {
                    row.warnings.push("allocated_bytes_unavailable".into());
                }
                if sample.volume_free_bytes.is_none() {
                    row.warnings.push("volume_free_bytes_unavailable".into());
                }
                if probes
                    .iter()
                    .flatten()
                    .flatten()
                    .filter(|other| {
                        other.sample.file_id == sample.file_id
                            && other.sample.volume_id == sample.volume_id
                    })
                    .count()
                    > 1
                {
                    row.blockers.push("shared_disk".into());
                }
                if incomplete {
                    row.blockers.push("ownership_unknown".into());
                }
                match p.dynamic {
                    Some(true) => (),
                    Some(false) => row.blockers.push("unsupported_disk_type".into()),
                    None => row.blockers.push("disk_type_unknown".into()),
                }
                if let Some(sid) = &p.sid {
                    if row.blockers.is_empty() {
                        row.binding = Some(Binding {
                            name: d.name.clone(),
                            registration_id: r.id.clone(),
                            sid: sid.clone(),
                            path: p.path.clone(),
                            volume_id: sample.volume_id.clone(),
                            file_id: sample.file_id,
                            disk_type: "dynamic_vhdx".into(),
                        });
                    }
                } else {
                    row.blockers.push("owner_unverified".into());
                }
                match p.attached {
                    _ if d.running => row.blockers.push("disk_attached".into()),
                    Some(true) => row.blockers.push("disk_attached".into()),
                    None => row.blockers.push("attachment_unknown".into()),
                    Some(false) => (),
                }
            } else if let Err(error) = &probes[idx] {
                row.blockers.push("inaccessible_disk".into());
                row.warnings
                    .push(super::wire::display_text(&format!("{error:#}")));
            } else {
                row.blockers.push("registration_unknown".into());
            }
        } else {
            row.blockers.push("registration_unknown".into());
        }
        rows.push(row);
    }
    Ok(rows)
}

#[cfg(windows)]
pub(super) fn inspect(name: Option<&str>) -> Result<Vec<Observation>> {
    let (ds, legacy) = inventory::list_with_legacy()?;
    let regs = if ds.is_empty() {
        Vec::new()
    } else {
        inventory::registrations(&legacy)?
    };
    observe(&ds, &regs, name, &mut native::Windows)
}

#[cfg(windows)]
pub(super) fn recheck(bound: &Binding) -> Result<Observation> {
    let row = inspect(Some(&bound.name))?.remove(0);
    ensure!(
        row.binding.as_ref() == Some(bound),
        "WSL disk identity changed"
    );
    Ok(row)
}

#[cfg(windows)]
pub(super) mod native {
    use super::*;
    use anyhow::Context;
    use std::{
        fs::{File, OpenOptions},
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        ptr::null_mut,
    };
    use windows_sys::Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::{FileSystem::*, Vhd::*},
        System::{SystemInformation::GetSystemTime, Threading::*},
    };
    pub(super) struct Windows;
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    pub(in crate::wsl) fn root(drive: &str) -> Result<String> {
        // Reject SUBST and redirected DOS devices before resolving the mount.
        let mut device = [0u16; 512];
        // SAFETY: terminated drive name and writable character buffer.
        ensure!(
            unsafe {
                QueryDosDeviceW(
                    wide(&drive[..2]).as_ptr(),
                    device.as_mut_ptr(),
                    device.len() as u32,
                )
            } != 0,
            "Unknown drive"
        );
        let end = device
            .iter()
            .position(|c| *c == 0)
            .context("Invalid device")?;
        let device = String::from_utf16(&device[..end])?;
        ensure!(
            device
                .strip_prefix(r"\Device\HarddiskVolume")
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit())),
            "Redirected drive"
        );
        mount_root(drive)
    }

    fn mount_root(path: &str) -> Result<String> {
        let mut buf = [0u16; 64];
        let drive = wide(path);
        // SAFETY: terminated drive root and writable buffer in UTF-16 units.
        unsafe {
            const FIXED: u32 = 3;
            ensure!(
                GetVolumeNameForVolumeMountPointW(
                    drive.as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len() as u32
                ) != 0
                    && GetDriveTypeW(buf.as_ptr()) == FIXED,
                "Unsupported volume"
            );
        }
        let end = buf.iter().position(|c| *c == 0).context("Invalid volume")?;
        let root = String::from_utf16(&buf[..end])?;
        ensure!(
            root.starts_with(r"\\?\Volume{") && root.ends_with(r"}\"),
            "Invalid volume"
        );
        Ok(root)
    }

    fn mounted_volume(path: &str, folder: &str) -> Result<(String, String)> {
        // A junction has the same tag. Require an exact reverse mapping from
        // the mount manager, then descend via the volume GUID, never the link.
        let guid = mount_root(path)?;
        let mut paths = vec![0u16; 32768];
        let mut size = 0;
        // SAFETY: terminated GUID path, writable MULTI_SZ and length outputs.
        ensure!(
            unsafe {
                GetVolumePathNamesForVolumeNameW(
                    wide(&guid).as_ptr(),
                    paths.as_mut_ptr(),
                    paths.len() as u32,
                    &mut size,
                )
            } != 0,
            "Cannot verify mount"
        );
        let paths = paths
            .split(|c| *c == 0)
            .take_while(|p| !p.is_empty())
            .map(String::from_utf16)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((guid, mount_label(folder, &paths)?))
    }

    fn canonical(file: &File) -> Result<String> {
        let mut buf = vec![0u16; 32768];
        // SAFETY: live file and writable buffer in UTF-16 units.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                VOLUME_NAME_GUID,
            )
        } as usize;
        ensure!(n > 0 && n < buf.len(), "Cannot identify disk");
        Ok(String::from_utf16(&buf[..n])?)
    }

    // Each query uses the SDK structure corresponding to its information class.
    macro_rules! info {
        ($file:expr,$class:ident,$ty:ty) => {{
            let mut out = <$ty>::default();
            // SAFETY: live handle, typed output and matching size.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    $file.as_raw_handle(),
                    $class,
                    std::ptr::from_mut(&mut out).cast(),
                    std::mem::size_of_val(&out) as u32,
                )
            };
            (ok != 0).then_some(out)
        }};
    }
    fn id(file: &File) -> Result<u128> {
        let id = info!(file, FileIdInfo, FILE_ID_INFO).context("Missing file ID")?;
        let value = u128::from_le_bytes(id.FileId.Identifier);
        ensure!(value != 0, "Invalid file ID");
        Ok(value)
    }

    pub(in crate::wsl) fn open(path: &str, ancestor: bool) -> Result<(File, bool)> {
        // Deny directory writes and deletion while descending. WSL may have
        // an active writer on the final file, whose identity we also pin.
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | if ancestor { 0 } else { READ_CONTROL })
            .share_mode(FILE_SHARE_READ | if ancestor { 0 } else { FILE_SHARE_WRITE })
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let info = info!(file, FileAttributeTagInfo, FILE_ATTRIBUTE_TAG_INFO)
            .context("Missing attributes")?;
        let attrs = info.FileAttributes;
        const MOUNT_POINT: u32 = 0xa0000003;
        let mount =
            ancestor && info.ReparseTag == MOUNT_POINT && attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        check_component(
            attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 && !mount,
            attrs & FILE_ATTRIBUTE_DIRECTORY != 0,
            ancestor,
        )?;
        ensure!(
            canonical(&file)?.eq_ignore_ascii_case(path),
            "Redirected disk path"
        );
        Ok((file, mount))
    }

    pub(in crate::wsl) fn owner(file: &File) -> Option<String> {
        let mut token = null_mut();
        let mut buf = [0usize; 128];
        let mut len = 0;
        // SAFETY: aligned token buffer, live token and file. Both API-allocated
        // outputs are released with LocalFree after their last use.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let token = OwnedHandle::from_raw_handle(token);
            if GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buf.as_mut_ptr().cast(),
                std::mem::size_of_val(&buf) as u32,
                &mut len,
            ) == 0
            {
                return None;
            }
            let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let mut owner = null_mut();
            let mut descriptor = null_mut();
            if GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            ) != ERROR_SUCCESS
            {
                return None;
            }
            let same = !owner.is_null() && EqualSid(owner, sid) != 0;
            LocalFree(descriptor);
            let mut text = null_mut();
            if !same || ConvertSidToStringSidW(sid, &mut text) == 0 {
                return None;
            }
            let mut n = 0;
            while *text.add(n) != 0 {
                n += 1;
            }
            let result = String::from_utf16(std::slice::from_raw_parts(text, n)).ok();
            LocalFree(text.cast());
            result
        }
    }

    fn metadata(path: &str) -> (Option<bool>, Option<bool>) {
        let ty = VIRTUAL_STORAGE_TYPE {
            DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
            VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
        };
        let params = OPEN_VIRTUAL_DISK_PARAMETERS {
            Version: OPEN_VIRTUAL_DISK_VERSION_2,
            Anonymous: OPEN_VIRTUAL_DISK_PARAMETERS_0 {
                Version2: OPEN_VIRTUAL_DISK_PARAMETERS_0_1 {
                    GetInfoOnly: 1,
                    ReadOnly: 1,
                    ..Default::default()
                },
            },
        };
        let mut handle = null_mut();
        // SAFETY: terminated path and matching versioned SDK structures.
        // V2 requires NONE access. Never open a differencing disk's parents.
        unsafe {
            if OpenVirtualDisk(
                &ty,
                wide(path).as_ptr(),
                VIRTUAL_DISK_ACCESS_NONE,
                OPEN_VIRTUAL_DISK_FLAG_NO_PARENTS,
                &params,
                &mut handle,
            ) != ERROR_SUCCESS
            {
                return (None, None);
            }
            let handle = OwnedHandle::from_raw_handle(handle);
            let query = |version| {
                let mut out = GET_VIRTUAL_DISK_INFO {
                    Version: version,
                    ..Default::default()
                };
                let mut size = std::mem::size_of_val(&out) as u32;
                (GetVirtualDiskInformation(handle.as_raw_handle(), &mut size, &mut out, null_mut())
                    == ERROR_SUCCESS)
                    .then_some(out.Anonymous)
            };
            // Provider subtype 3 is dynamic, 2 fixed and 4 differencing.
            (
                query(GET_VIRTUAL_DISK_INFO_PROVIDER_SUBTYPE).map(|q| q.ProviderSubtype == 3),
                query(GET_VIRTUAL_DISK_INFO_IS_LOADED).map(|q| q.IsLoaded != 0),
            )
        }
    }

    impl Observer for Windows {
        fn probe(&mut self, path: &str) -> Result<Probe> {
            let drive_root = root(&path[..3])?;
            let mut volume_id = drive_root.clone();
            let mut volume = path[..2].to_owned();
            let mut folder = path[..3].to_owned();
            let mut current = volume_id.clone();
            let mut pins = Vec::new();
            let mut parts = path[3..].split('\\').peekable();
            while let Some(part) = parts.next() {
                current.push_str(part);
                if parts.peek().is_some() {
                    let (pin, mount) = open(&current, true)?;
                    pins.push(pin);
                    current.push('\\');
                    folder.push_str(part);
                    folder.push('\\');
                    if mount {
                        (volume_id, volume) = mounted_volume(&current, &folder)?;
                        current.clone_from(&volume_id);
                    }
                }
            }
            let file = open(&current, false)?.0;
            let canonical_path = canonical(&file)?;
            let file_id = id(&file)?;
            let standard = info!(file, FileStandardInfo, FILE_STANDARD_INFO)
                .context("Missing file information")?;
            // SAFETY: the handle remains open throughout the query.
            ensure!(
                unsafe { GetFileType(file.as_raw_handle()) } == FILE_TYPE_DISK
                    && standard.NumberOfLinks == 1
                    && !standard.DeletePending,
                "Unsupported disk file"
            );
            let sid = owner(&file);
            let (dynamic, attached) = metadata(&canonical_path);
            let mut free = 0;
            let mut time = SYSTEMTIME::default();
            // SAFETY: writable UTC and total free byte outputs, terminated volume root.
            let volume_free_bytes = unsafe {
                GetSystemTime(&mut time);
                (GetDiskFreeSpaceExW(wide(&volume_id).as_ptr(), null_mut(), null_mut(), &mut free)
                    != 0)
                    .then_some(free)
            };
            let sampled_at = format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
                time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
            );
            let attrs = info!(file, FileAttributeTagInfo, FILE_ATTRIBUTE_TAG_INFO)
                .context("Missing attributes")?
                .FileAttributes;
            let allocated_bytes = allocation(
                attrs & (FILE_ATTRIBUTE_SPARSE_FILE | FILE_ATTRIBUTE_COMPRESSED) != 0,
                standard.AllocationSize,
                info!(file, FileCompressionInfo, FILE_COMPRESSION_INFO)
                    .map(|i| i.CompressedFileSize),
            );
            ensure!(root(&path[..3])? == drive_root, "Volume changed");
            let after_id = id(&open(&current, false)?.0)?;
            Ok(Probe {
                path: canonical_path,
                volume,
                sid,
                dynamic,
                attached,
                after_id,
                sample: Sample {
                    file_id,
                    volume_id,
                    sampled_at,
                    allocated_bytes,
                    volume_free_bytes,
                },
            })
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Fake {
        replaced: bool,
        reparse: bool,
        visited: Vec<String>,
    }
    impl Observer for Fake {
        fn probe(&mut self, path: &str) -> Result<Probe> {
            self.visited.push(path.into());
            ensure!(!path.contains("Denied"), "access denied");
            check_component(self.reparse, true, true)?;
            Ok(Probe {
                path: path.into(),
                volume: "D:".into(),
                sid: Some("user".into()),
                dynamic: Some(true),
                attached: None,
                sample: Sample {
                    volume_id: "volume-D".into(),
                    file_id: 7,
                    sampled_at: "2026-12-21T08:00:00Z".into(),
                    allocated_bytes: allocation(true, 1 << 30, Some(4096)),
                    volume_free_bytes: Some(8192),
                },
                after_id: if self.replaced { 8 } else { 7 },
            })
        }
    }
    fn reg(name: &str) -> Registration {
        Registration {
            id: name.into(),
            name: name.into(),
            path: Ok(Some(format!(r"D:\{name}\ext4.vhdx"))),
        }
    }
    #[test]
    fn reclaim_disk_binding() {
        let mut observer = Fake::default();
        let (eligible, legacy_names) = {
            inventory::parse_with_legacy(b"NAME  STATE  VERSION\nUbuntu  Stopped  2\nDenied  Running  2\ndocker-desktop  Running  2\nLegacy  Stopped  1", b"Denied\ndocker-desktop").unwrap()
        };
        assert!(legacy_names.contains("Legacy"));
        let ds = eligible;
        let rows = observe(&ds, &[reg("Ubuntu"), reg("Denied")], None, &mut observer).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[1].warnings.iter().any(|w| w.contains("access denied")));
        let default_path =
            |base: &str| inventory::disk_path(false, Ok(Some(base.into())), Ok(None));
        assert!(default_path("C:").is_err());
        assert!(default_path(r"\\?\C:").is_err());
        assert_eq!(default_path(r"C:\").unwrap().unwrap(), r"C:\ext4.vhdx");
        assert!(rows[1].sample.is_none());
        assert!(rows[0].blockers.iter().any(|b| b == "ownership_unknown"));
        let mounted = rows.into_iter().next().unwrap();
        assert_eq!(mounted.sample.as_ref().unwrap().allocated_bytes, Some(4096));
        assert_eq!(mounted.sample.unwrap().volume_id, "volume-D");
        assert_eq!(mounted.volume, "D:");
        let regs = [reg("Ubuntu"), reg("docker-desktop")];
        let single_requested = observe(&ds, &regs, Some("Ubuntu"), &mut observer)
            .unwrap()
            .remove(0);
        assert!(single_requested.blockers.iter().any(|b| b == "shared_disk"));
        assert!(single_requested.binding.is_none());
        for name in ["docker-desktop", "Legacy", "ubuntu"] {
            assert!(observe(&ds, &regs, Some(name), &mut observer).is_err());
        }
        assert!(observe(&[], &[], None, &mut observer).unwrap().is_empty());
        assert_eq!(allocation(true, 1 << 30, None), None);
        assert_eq!(allocation(false, 8192, Some(5000)), Some(8192));
        for bad in [
            r"\\host\share\ext4.vhdx",
            r"C:\..\x.vhdx",
            r"D:\file:stream.vhdx",
            r"\\?\GLOBALROOT\x.vhdx",
        ] {
            assert!(local_path(bad).is_err());
        }
        let mut legacy = reg("Legacy");
        legacy.path = inventory::disk_path(
            legacy_names.contains(&legacy.name),
            Ok(Some(r"D:\Legacy".into())),
            Ok(None),
        );
        assert!(legacy.path.as_ref().unwrap().is_none());
        assert_eq!(
            inventory::disk_path(
                true,
                Ok(Some(r"D:\Legacy".into())),
                Ok(Some("alias.vhdx".into()))
            )
            .unwrap()
            .as_deref(),
            Some(r"D:\Legacy\alias.vhdx")
        );
        let healthy = observe(&ds[..1], &[reg("Ubuntu"), legacy], None, &mut observer)
            .unwrap()
            .remove(0);
        for preview in [false, true] {
            let report = super::super::storage::report(std::slice::from_ref(&healthy), preview);
            let json = serde_json::to_value(report).unwrap();
            let rows = json["distributions"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["name"], "Ubuntu");
            assert_eq!(rows[0].get("guest"), Some(&serde_json::Value::Null));
        }
        assert!(healthy.binding.is_some());
        assert_eq!(healthy.blockers, ["attachment_unknown"]);
        for reparse in [false, true] {
            observer.reparse = reparse;
            observer.replaced = !reparse;
            assert!(
                observe(&ds, &regs, Some("Ubuntu"), &mut observer).unwrap()[0]
                    .sample
                    .is_none()
            );
        }
        let mounts = [r"C:\Disks\".to_owned(), r"D:\".to_owned()];
        assert_eq!(mount_label(r"C:\Disks\", &mounts).unwrap(), "D:");
        assert!(mount_label(r"C:\Junction\", &mounts).is_err());
        assert_eq!(inventory::WSL_RESOLUTIONS.get(), 0);
    }
}
