//! Starts a program in a Windows AppContainer that is allowed nothing.

use anyhow::{Context, Result, ensure};
use std::{
    ffi::c_void,
    fs::File,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::null_mut,
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree,
            SetHandleInformation,
        },
        Security::{
            ACL,
            Authorization::{
                EXPLICIT_ACCESS_W, GetNamedSecurityInfoW, SE_FILE_OBJECT, SET_ACCESS,
                SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_W,
            },
            DACL_SECURITY_INFORMATION, FreeSid,
            Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName},
            PSECURITY_DESCRIPTOR, PSID, SECURITY_CAPABILITIES, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        },
        Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ},
        System::{
            JobObjects::{
                CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Pipes::CreatePipe,
            Power::{
                ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
                DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
                InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
                PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION,
                STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute,
            },
        },
    },
    core::{PCWSTR, PWSTR, w},
};

const PROFILE: PCWSTR = w!("Teal.Player");
const MEMORY_LIMIT: usize = 2 << 30;

// Values from winbase.h (PROCESS_CREATION_MITIGATION_POLICY_*).
const NO_EXTENSION_POINTS: u64 = 1 << 32;
const STRICT_HANDLES: u64 = 1 << 24;
const NO_REMOTE_IMAGES: u64 = 1 << 52;
const NO_LOW_LABEL_IMAGES: u64 = 1 << 56;
const PREFER_SYSTEM_IMAGES: u64 = 1 << 60;
const MITIGATIONS: u64 = NO_EXTENSION_POINTS
    | STRICT_HANDLES
    | NO_REMOTE_IMAGES
    | NO_LOW_LABEL_IMAGES
    | PREFER_SYSTEM_IMAGES;

/// Windows ends the program when this is dropped, also when Teal itself crashes.
pub struct Process {
    _job: OwnedHandle,
}

/// Keeps the screen on for as long as the calling thread runs, or until turned off.
pub fn keep_screen_on(on: bool) {
    let flags = if on {
        ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: takes only flags.
    unsafe { SetThreadExecutionState(flags) };
}

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

struct Sid(PSID);

impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: both functions that make a Sid ask for FreeSid.
        unsafe { FreeSid(self.0) };
    }
}

/// The identity of the sandbox. Windows remembers it after the first time.
fn identity() -> Result<Sid> {
    // SAFETY: all texts end in zero and live long enough.
    unsafe {
        match CreateAppContainerProfile(PROFILE, w!("Teal player"), w!("Teal player"), None) {
            Ok(sid) => Ok(Sid(sid)),
            Err(e) if e.code() == ERROR_ALREADY_EXISTS.to_hresult() => {
                Ok(Sid(DeriveAppContainerSidFromAppContainerName(PROFILE)?))
            }
            Err(e) => Err(e).context("Windows could not make a sandbox for the player"),
        }
    }
}

/// Lets the sandbox read its own program folder, which it otherwise can't.
fn allow_reading(folder: &Path, sid: &Sid) -> Result<()> {
    let path = wide(folder);
    // SAFETY: the pointers stay valid during each call, and Windows' memory is freed once.
    unsafe {
        let (mut old, mut new): (*mut ACL, *mut ACL) = (null_mut(), null_mut());
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        GetNamedSecurityInfoW(
            PCWSTR(path.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old),
            None,
            &mut descriptor,
        )
        .ok()?;
        let rule = EXPLICIT_ACCESS_W {
            grfAccessPermissions: (FILE_GENERIC_READ | FILE_GENERIC_EXECUTE).0,
            grfAccessMode: SET_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: TRUSTEE_W {
                TrusteeForm: TRUSTEE_IS_SID,
                ptstrName: PWSTR(sid.0.0.cast()),
                ..Default::default()
            },
        };
        let made = SetEntriesInAclW(Some(&[rule]), Some(old), &mut new).ok();
        let set = made.and_then(|()| {
            SetNamedSecurityInfoW(
                PCWSTR(path.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(new),
                None,
            )
            .ok()
        });
        LocalFree(Some(HLOCAL(new.cast())));
        LocalFree(Some(HLOCAL(descriptor.0)));
        Ok(set?)
    }
}

/// A pipe. Only the end that the child gets can be inherited.
fn pipe(child_reads: bool, buffer: u32) -> Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: CreatePipe fills in two new handles, which are owned from here on.
    unsafe {
        CreatePipe(&mut read, &mut write, None, buffer)?;
        let ends = (
            OwnedHandle::from_raw_handle(read.0),
            OwnedHandle::from_raw_handle(write.0),
        );
        let child = if child_reads { read } else { write };
        SetHandleInformation(child, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;
        Ok(ends)
    }
}

fn job() -> Result<OwnedHandle> {
    // SAFETY: the handle is new, and the size matches the structure.
    unsafe {
        let job = OwnedHandle::from_raw_handle(CreateJobObjectW(None, None)?.0);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = MEMORY_LIMIT;
        SetInformationJobObject(
            HANDLE(job.as_raw_handle()),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )?;
        Ok(job)
    }
}

/// Returns the program with its output and input.
pub fn start(folder: &Path, program: &str, arguments: &str) -> Result<(Process, File, File)> {
    let sid = identity()?;
    // This fails on a drive or folder where the rule can't be set. The program can
    // still have access there, so only its start decides.
    let _ = allow_reading(folder, &sid);

    let (input, to_child) = pipe(true, 1 << 20)?;
    let (from_child, output) = pipe(false, 1 << 22)?;
    let job = job()?;

    let path = folder.join(program);
    ensure!(
        !path.as_os_str().encode_wide().any(|c| c == b'"' as u16),
        "The player's folder has a name that can't be used."
    );
    let mut command = std::ffi::OsString::from("\"");
    command.push(&path);
    command.push("\" ");
    command.push(arguments);
    let mut command = wide(command);

    // Nothing from Teal's own surroundings, only what Windows needs.
    let variable = |name: &str| std::env::var_os(name).unwrap_or_default();
    let root = variable("SystemRoot");
    let mut environment = Vec::new();
    for (name, value) in [
        ("LOCALAPPDATA", variable("LOCALAPPDATA")),
        ("PATH", Path::new(&root).join("System32").into_os_string()),
        ("SystemRoot", root.clone()),
        ("windir", root),
    ] {
        environment.extend(format!("{name}=").encode_utf16());
        environment.extend(wide(value));
    }
    environment.push(0);

    let handles = [
        HANDLE(input.as_raw_handle()),
        HANDLE(output.as_raw_handle()),
    ];
    let jobs = [HANDLE(job.as_raw_handle())];
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: sid.0,
        ..Default::default()
    };
    let no_programs = 1u32;
    let mitigations = MITIGATIONS;
    let attributes: [(u32, *const c_void, usize); 5] = [
        (
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            (&raw const capabilities).cast(),
            size_of_val(&capabilities),
        ),
        (
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            handles.as_ptr().cast(),
            size_of_val(&handles),
        ),
        (
            PROC_THREAD_ATTRIBUTE_JOB_LIST,
            jobs.as_ptr().cast(),
            size_of_val(&jobs),
        ),
        (
            PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
            (&raw const no_programs).cast(),
            size_of_val(&no_programs),
        ),
        (
            PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY,
            (&raw const mitigations).cast(),
            size_of_val(&mitigations),
        ),
    ];

    // SAFETY: everything the list and the call point to lives until the end of this
    // function, and the list has room for every attribute.
    unsafe {
        let count = attributes.len() as u32;
        let mut bytes = 0;
        // This first call only asks for the size.
        let _ = InitializeProcThreadAttributeList(None, count, None, &mut bytes);
        let mut memory = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(memory.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), count, None, &mut bytes)?;
        let started = (|| {
            for (kind, value, len) in attributes {
                UpdateProcThreadAttribute(list, 0, kind as usize, Some(value), len, None, None)?;
            }
            let startup = STARTUPINFOEXW {
                StartupInfo: STARTUPINFOW {
                    cb: size_of::<STARTUPINFOEXW>() as u32,
                    dwFlags: STARTF_USESTDHANDLES,
                    hStdInput: handles[0],
                    hStdOutput: handles[1],
                    ..Default::default()
                },
                lpAttributeList: list,
            };
            let mut made = PROCESS_INFORMATION::default();
            CreateProcessW(
                PCWSTR(wide(&path).as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                true,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
                Some(environment.as_ptr().cast()),
                PCWSTR(wide(folder).as_ptr()),
                &startup.StartupInfo,
                &mut made,
            )?;
            drop(OwnedHandle::from_raw_handle(made.hThread.0));
            drop(OwnedHandle::from_raw_handle(made.hProcess.0));
            windows::core::Result::Ok(())
        })();
        DeleteProcThreadAttributeList(list);
        started.context("Windows could not start the player")?;
    }
    // Teal's copies of the child's ends close here, so a closed player is noticed.
    Ok((Process { _job: job }, from_child.into(), to_child.into()))
}
