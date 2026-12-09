//! Windows diagnostic directory provisioning and verification.

use super::{wide, Handle};
use std::{
    ffi::{c_void, OsString},
    fs, io,
    mem::size_of,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::{addr_of, null, null_mut},
};
use windows_sys::{
    Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem as nt},
    Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{
            Com::CoTaskMemFree,
            SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
            IO::IO_STATUS_BLOCK,
        },
        UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath},
    },
};

const DIRECTORY_SD: &str = "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
const INSTALLER_SID: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const DIRECTORY_ACCESS: u32 = READ_CONTROL | FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY;
const HISTORY: &str = "DebugHistory";

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn repair(path: &Path, reason: &str, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!(
            "{reason}: {} ({error}). Have an administrator review this location. For Venera data, \
             stop the collector and boot capture, move the affected Venera entry aside for backup, \
             then run Setup again.",
            path.display()
        ),
    )
}

fn descriptor(sddl: &str) -> io::Result<Local> {
    let mut sd = Local(null_mut());
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(sddl).as_ptr(),
            SDDL_REVISION_1,
            &mut sd.0,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(sd)
}

fn known_folder() -> io::Result<Vec<u16>> {
    let mut name = null_mut();
    let status = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, null_mut(), &mut name) };
    let result = if status == 0 && !name.is_null() {
        // The Known Folder API returns an allocated, NUL-terminated UTF-16 path.
        let len = (0..).take_while(|&i| unsafe { *name.add(i) != 0 }).count();
        Ok(unsafe { std::slice::from_raw_parts(name, len) }.to_vec())
    } else {
        Err(io::Error::other(format!(
            "Resolving the Windows ProgramData folder failed (HRESULT {status:#010x}). Have an administrator review the Windows Known Folder configuration."
        )))
    };
    unsafe { CoTaskMemFree(name.cast()) };
    result
}

fn component(name: &[u16]) -> bool {
    !name.is_empty()
        && !matches!(name.last(), Some(0x2e | 0x20))
        && name.iter().all(|&c| {
            c >= 32
                && ![b'\\', b'/', b':', b'*', b'?', b'"', b'<', b'>', b'|']
                    .map(u16::from)
                    .contains(&c)
        })
}

// A verified parent may grant creation of peers, as the standard ProgramData ACL does.
#[derive(Clone, Copy)]
enum Policy {
    WindowsParent { installer: PSID, volume: bool },
    VeneraParent,
    Diagnostic { directory: bool, protected: bool },
}

unsafe fn trusted(sid: PSID, policy: Policy) -> bool {
    !sid.is_null()
        && IsValidSid(sid) != 0
        && (IsWellKnownSid(sid, WinLocalSystemSid) != 0
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            || matches!(policy, Policy::WindowsParent { installer, .. } if EqualSid(sid, installer) != 0))
}

// `sd` is a valid descriptor obtained from the kernel or the SDDL converter.
unsafe fn accepts(sd: PSECURITY_DESCRIPTOR, policy: Policy) -> bool {
    let mut owner = null_mut();
    let mut acl = null_mut();
    let (mut present, mut defaulted, mut control, mut revision) = (0, 0, 0, 0);
    if GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted) == 0
        || !trusted(owner, policy)
        || GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted) == 0
        || present == 0
        || acl.is_null()
        || IsValidAcl(acl) == 0
        || GetSecurityDescriptorControl(sd, &mut control, &mut revision) == 0
    {
        return false;
    }
    if matches!(
        policy,
        Policy::Diagnostic {
            protected: true,
            ..
        }
    ) && control & SE_DACL_PROTECTED == 0
    {
        return false;
    }
    let parent = matches!(policy, Policy::WindowsParent { .. } | Policy::VeneraParent);
    let (mut system, mut admins) = (false, false);
    for i in 0..u32::from((*acl).AceCount) {
        let mut raw = null_mut();
        if GetAce(acl, i, &mut raw) == 0 {
            return false;
        }
        let header = *raw.cast::<ACE_HEADER>();
        if parent
            && (u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
                || header.AceType == ACCESS_DENIED_ACE_TYPE as u8)
        {
            continue;
        }
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE as u8 {
            return false;
        }
        let ace = raw.cast::<ACCESS_ALLOWED_ACE>();
        let sid = addr_of!((*ace).SidStart).cast_mut().cast();
        let mut mask = (*ace).Mask;
        let mapping = GENERIC_MAPPING {
            GenericRead: FILE_GENERIC_READ,
            GenericWrite: FILE_GENERIC_WRITE,
            GenericExecute: FILE_GENERIC_EXECUTE,
            GenericAll: FILE_ALL_ACCESS,
        };
        MapGenericMask(&mut mask, &mapping);
        if parent {
            let replace = FILE_DELETE_CHILD
                | WRITE_DAC
                | WRITE_OWNER
                | if matches!(policy, Policy::WindowsParent { volume: true, .. }) {
                    0
                } else {
                    DELETE
                };
            if mask & replace != 0 && !trusted(sid, policy) {
                return false;
            }
        } else {
            let flags = match policy {
                Policy::Diagnostic {
                    directory: true, ..
                } => OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
                _ => 0,
            };
            if !trusted(sid, policy)
                || mask != FILE_ALL_ACCESS
                || u32::from(header.AceFlags) & !INHERITED_ACE != flags
            {
                return false;
            }
            system |= IsWellKnownSid(sid, WinLocalSystemSid) != 0;
            admins |= IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0;
        }
    }
    parent || (system && admins)
}

fn check_security(handle: &Handle, path: &Path, policy: Policy) -> io::Result<()> {
    let mut sd = Local(null_mut());
    let status = unsafe {
        GetSecurityInfo(
            handle.0,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd.0,
        )
    };
    if status != 0 {
        return Err(repair(
            path,
            "Reading data permissions failed",
            io::Error::from_raw_os_error(status as i32),
        ));
    }
    if !unsafe { accepts(sd.0, policy) } {
        return Err(repair(
            path,
            "Unexpected data ownership or permissions",
            io::ErrorKind::PermissionDenied.into(),
        ));
    }
    Ok(())
}

fn check_type(handle: &Handle, path: &Path, directory: bool) -> io::Result<()> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(handle.0, &mut info) } == 0 {
        return Err(repair(
            path,
            "Checking the data entry failed",
            io::Error::last_os_error(),
        ));
    }
    if unsafe { GetFileType(handle.0) } != FILE_TYPE_DISK
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(repair(
            path,
            "Unexpected data entry type",
            io::ErrorKind::InvalidData.into(),
        ));
    }
    Ok(())
}

fn open_child(
    parent: &Handle,
    path: &Path,
    mut name: Vec<u16>,
    directory: bool,
    create: Option<&Local>,
) -> io::Result<Option<Handle>> {
    let bytes = name
        .len()
        .checked_mul(2)
        .and_then(|n| u16::try_from(n).ok());
    let Some(bytes) = bytes.filter(|_| component(&name)) else {
        return Err(repair(
            path,
            "Unexpected data entry name",
            io::ErrorKind::InvalidInput.into(),
        ));
    };
    let mut leaf = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name.as_mut_ptr(),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.0,
        ObjectName: &mut leaf,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: create.map_or(null(), |sd| sd.0.cast()),
        SecurityQualityOfService: null_mut(),
    };
    let mut h = Handle(null_mut());
    let status = unsafe {
        nt::NtCreateFile(
            &mut h.0,
            (if directory {
                DIRECTORY_ACCESS
            } else {
                READ_CONTROL | FILE_READ_ATTRIBUTES
            }) | SYNCHRONIZE,
            &attrs,
            &mut IO_STATUS_BLOCK::default(),
            null(),
            FILE_ATTRIBUTE_NORMAL,
            if directory {
                SHARE
            } else {
                SHARE | FILE_SHARE_DELETE
            },
            if create.is_some() {
                nt::FILE_OPEN_IF
            } else {
                nt::FILE_OPEN
            },
            nt::FILE_OPEN_REPARSE_POINT
                | nt::FILE_SYNCHRONOUS_IO_NONALERT
                | if create.is_some() {
                    nt::FILE_DIRECTORY_FILE
                } else {
                    0
                },
            null(),
            0,
        )
    };
    if status < 0 {
        let code = unsafe { RtlNtStatusToDosError(status) };
        if code == ERROR_FILE_NOT_FOUND && create.is_none() {
            return Ok(None);
        }
        return Err(repair(
            path,
            "Opening the data entry failed",
            io::Error::from_raw_os_error(code as i32),
        ));
    }
    check_type(&h, path, directory)?;
    Ok(Some(h))
}

fn required(handle: Option<Handle>, path: &Path) -> io::Result<Handle> {
    handle.ok_or_else(|| {
        repair(
            path,
            "Data directory is missing",
            io::ErrorKind::NotFound.into(),
        )
    })
}

pub(super) struct Tree {
    // Directory list access participates in share checking and pins each name during provisioning.
    directories: Vec<(PathBuf, Handle)>,
}

impl Tree {
    pub(super) fn open() -> io::Result<Self> {
        let path = known_folder()?;
        let folder = PathBuf::from(OsString::from_wide(&path));
        let bad_volume = || {
            repair(
                &folder,
                "Select a ProgramData location on a local NTFS volume",
                io::ErrorKind::Unsupported.into(),
            )
        };
        if path.len() < 4
            || path[0] > 127
            || !(path[0] as u8).is_ascii_alphabetic()
            || path[1..3] != [u16::from(b':'), u16::from(b'\\')]
        {
            return Err(bad_volume());
        }
        let drive = PathBuf::from(OsString::from_wide(&path[..3]));
        let drive_wide = [path[0], path[1], path[2], 0];
        const DRIVE_FIXED: u32 = 3;
        if unsafe { GetDriveTypeW(drive_wide.as_ptr()) } != DRIVE_FIXED {
            return Err(bad_volume());
        }
        let open = Handle(unsafe {
            CreateFileW(
                drive_wide.as_ptr(),
                DIRECTORY_ACCESS,
                SHARE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                null_mut(),
            )
        });
        if open.0 == INVALID_HANDLE_VALUE {
            return Err(repair(
                &drive,
                "Opening the Windows data volume failed",
                io::Error::last_os_error(),
            ));
        }
        check_type(&open, &drive, true)?;
        let mut resolved = [0; 32];
        let mut fs = [0; 16];
        let count = unsafe {
            GetFinalPathNameByHandleW(open.0, resolved.as_mut_ptr(), resolved.len() as u32, 0)
        };
        let expected = format!(r"\\?\{}", drive.display());
        if count as usize != expected.len()
            || !String::from_utf16_lossy(&resolved[..expected.len()])
                .eq_ignore_ascii_case(&expected)
            || unsafe {
                GetVolumeInformationByHandleW(
                    open.0,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    fs.as_mut_ptr(),
                    fs.len() as u32,
                )
            } == 0
            || !String::from_utf16_lossy(&fs[..4]).eq_ignore_ascii_case("NTFS")
            || fs[4] != 0
        {
            return Err(bad_volume());
        }
        let mut installer = Local(null_mut());
        if unsafe { ConvertStringSidToSidW(wide(INSTALLER_SID).as_ptr(), &mut installer.0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        check_security(
            &open,
            &drive,
            Policy::WindowsParent {
                installer: installer.0,
                volume: true,
            },
        )?;
        let parent_policy = Policy::WindowsParent {
            installer: installer.0,
            volume: false,
        };
        let mut tree = Self {
            directories: vec![(drive, open)],
        };
        for name in path[3..].split(|&c| c == b'\\' as u16) {
            let (parent, handle) = tree.directories.last().unwrap();
            let child = parent.join(OsString::from_wide(name));
            let open = required(
                open_child(handle, &child, name.to_vec(), true, None)?,
                &child,
            )?;
            check_security(&open, &child, parent_policy)?;
            tree.directories.push((child, open));
        }
        let (parent, handle) = tree.directories.last().unwrap();
        let root = parent.join("Venera");
        let sd = descriptor(DIRECTORY_SD)?;
        let open = required(
            open_child(
                handle,
                &root,
                "Venera".encode_utf16().collect(),
                true,
                Some(&sd),
            )?,
            &root,
        )?;
        check_security(&open, &root, Policy::VeneraParent)?;
        tree.directories.push((root, open));
        Ok(tree)
    }

    pub(super) fn history_path(&self) -> PathBuf {
        self.directories.last().unwrap().0.join(HISTORY)
    }

    pub(super) fn ensure_capture_directory(&self) -> io::Result<(PathBuf, Handle)> {
        let path = self.directories.last().unwrap().0.join("DebugCapture");
        let handle = required(self.diagnostic(&path, true)?, &path)?;
        Ok((path, handle))
    }

    /// Open a diagnostic leaf while pinning the ancestor chain. A missing probe is relative too.
    pub(super) fn diagnostic(&self, path: &Path, create: bool) -> io::Result<Option<Handle>> {
        let (parent, handle) = self.directories.last().unwrap();
        let name = path
            .file_name()
            .filter(|_| path.parent() == Some(parent.as_path()))
            .ok_or(io::ErrorKind::InvalidInput)?;
        let sd = create.then(|| descriptor(DIRECTORY_SD)).transpose()?;
        let Some(child) = open_child(
            handle,
            path,
            name.encode_wide().collect(),
            true,
            sd.as_ref(),
        )?
        else {
            return Ok(None);
        };
        check_security(
            &child,
            path,
            Policy::Diagnostic {
                directory: true,
                protected: true,
            },
        )?;
        // Each pinned ancestor now contains the next directory. NTFS name-surrogate reparse
        // points require an empty directory; recheck the handles before the first path-based read.
        for (path, handle) in &self.directories {
            check_type(handle, path, true)?;
        }
        check_contents(path, &child)?;
        Ok(Some(child))
    }
}

// Run at capture entry and journal open, before passing the paths to the corresponding storage code.
fn check_contents(path: &Path, handle: &Handle) -> io::Result<()> {
    let read_error = |error| repair(path, "Checking the data directory contents failed", error);
    for entry in fs::read_dir(path).map_err(read_error)? {
        let entry = entry.map_err(read_error)?;
        let path = entry.path();
        let directory = entry.file_type().map_err(read_error)?.is_dir();
        let name = entry.file_name().encode_wide().collect();
        let child = required(open_child(handle, &path, name, directory, None)?, &path)?;
        check_security(
            &child,
            &path,
            Policy::Diagnostic {
                directory,
                protected: false,
            },
        )?;
        if directory {
            check_contents(&path, &child)?;
        }
    }
    Ok(())
}

pub(super) fn capture_root() -> io::Result<PathBuf> {
    let tree = Tree::open()?;
    let (path, _handle) = tree.ensure_capture_directory()?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_directory_permissions_require_a_trusted_owner_and_protected_dacl() {
        let policy = Policy::Diagnostic {
            directory: true,
            protected: true,
        };
        for (sddl, expected) in [
            ("O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", true),
            ("O:SYG:BAD:P(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)", true),
            ("O:BUG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", false),
            ("O:BAG:BAD:(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", false),
            (
                "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;BU)",
                false,
            ),
            ("O:BAG:BAD:P(A;OICI;FA;;;SY)", false),
        ] {
            let sd = descriptor(sddl).unwrap();
            assert_eq!(unsafe { accepts(sd.0, policy) }, expected, "{sddl}");
        }
    }

    #[test]
    fn inherited_venera_parent_permissions_allow_creating_peers() {
        for (sddl, expected) in [
            (
                "O:BAG:BAD:(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;CIID;0x116;;;BU)",
                true,
            ),
            (
                "O:BAG:BAD:(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;CIID;0x40;;;BU)",
                false,
            ),
            ("O:BUG:BAD:(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)", false),
        ] {
            let sd = descriptor(sddl).unwrap();
            assert_eq!(
                unsafe { accepts(sd.0, Policy::VeneraParent) },
                expected,
                "{sddl}"
            );
        }
    }
}
