//! Explicit opt-in RDPDR shared-folder validation and cross-platform channel wiring.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf, Prefix};

use domain::model::SharedFolderRule;
use ironrdp_rdpdr::Rdpdr;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use ironrdp_rdpdr::pdu::efs::{CreateDisposition, CreateOptions, DesiredAccess};

const FIRST_TORII_DRIVE_DEVICE_ID: u32 = 100;

/// Validated, canonicalized local directory ready to announce over RDPDR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSharedFolder {
    pub device_id: u32,
    pub display_name: String,
    pub canonical_path: PathBuf,
    pub read_only: bool,
    pub is_root_path: bool,
}

/// Result of validating configured shared folders before starting an RDP connection.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PreparedSharedFolders {
    pub valid: Vec<ValidatedSharedFolder>,
    pub warnings: Vec<String>,
}

/// Detect filesystem roots or network share roots (`/`, `C:\`, `\\server\share`) that warrant user confirmation.
pub fn is_root_shared_path(path: &Path) -> bool {
    let mut components = path.components();
    match (components.next(), components.next(), components.next()) {
        (Some(Component::RootDir), None, _) => true,
        (Some(Component::Prefix(prefix)), Some(Component::RootDir), None) => {
            matches!(
                prefix.kind(),
                Prefix::Disk(_)
                    | Prefix::VerbatimDisk(_)
                    | Prefix::UNC(_, _)
                    | Prefix::VerbatimUNC(_, _)
            )
        }
        (Some(Component::Prefix(prefix)), None, None) => {
            matches!(
                prefix.kind(),
                Prefix::Disk(_)
                    | Prefix::VerbatimDisk(_)
                    | Prefix::UNC(_, _)
                    | Prefix::VerbatimUNC(_, _)
            )
        }
        _ => is_root_shared_path_str(&path.to_string_lossy()),
    }
}

/// Platform-agnostic root-path classifier supporting both Unix (`/`) and Windows (`C:\`, `\\server\share`) syntax.
pub fn is_root_shared_path_str(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed == "/" || trimmed == "\\" {
        return true;
    }

    // Drive letter root: `C:`, `C:\`, `C:/` (optionally with multiple trailing slashes).
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = &trimmed[2..];
        return rest.is_empty() || rest.chars().all(|ch| ch == '\\' || ch == '/');
    }

    // UNC share root: `\\server\share` or `//server/share` with no nested directory.
    let without_unc = trimmed
        .strip_prefix("\\\\")
        .or_else(|| trimmed.strip_prefix("//"));
    if let Some(unc) = without_unc {
        let parts: Vec<&str> = unc
            .split(['\\', '/'])
            .filter(|part| !part.is_empty())
            .collect();
        return parts.len() <= 2;
    }

    false
}

/// Validate `SharedFolderRule` entries cleanly, isolating missing or invalid folders as per-share warnings.
pub fn prepare_shared_folders(rules: &[SharedFolderRule]) -> PreparedSharedFolders {
    let mut prepared = PreparedSharedFolders::default();
    let mut seen_names = HashSet::new();
    let mut next_device_id = FIRST_TORII_DRIVE_DEVICE_ID;

    for rule in rules {
        if let Err(err) = rule.validate() {
            prepared
                .warnings
                .push(format!("shared folder '{}' skipped: {err}", rule.name));
            continue;
        }
        let clean_name = rule.name.trim().to_owned();
        if !seen_names.insert(clean_name.to_ascii_lowercase()) {
            prepared.warnings.push(format!(
                "shared folder '{clean_name}' skipped: duplicate share name"
            ));
            continue;
        }

        let path = Path::new(rule.local_path.trim());
        let canonical_path = match std::fs::canonicalize(path) {
            Ok(canonical) => canonical,
            Err(err) => {
                prepared.warnings.push(format!(
                    "shared folder '{clean_name}' ({}) is unavailable: {err}",
                    rule.local_path
                ));
                continue;
            }
        };

        let meta = match std::fs::metadata(&canonical_path) {
            Ok(meta) => meta,
            Err(err) => {
                prepared.warnings.push(format!(
                    "shared folder '{clean_name}' ({}) could not be inspected: {err}",
                    canonical_path.display()
                ));
                continue;
            }
        };

        if !meta.is_dir() {
            prepared.warnings.push(format!(
                "shared folder '{clean_name}' ({}) skipped: path is not a directory",
                canonical_path.display()
            ));
            continue;
        }

        let is_root =
            is_root_shared_path(&canonical_path) || is_root_shared_path_str(&rule.local_path);
        if is_root {
            prepared.warnings.push(format!(
                "shared folder '{clean_name}' exposes filesystem root '{}'",
                canonical_path.display()
            ));
        }

        prepared.valid.push(ValidatedSharedFolder {
            device_id: next_device_id,
            display_name: clean_name,
            canonical_path,
            read_only: rule.read_only,
            is_root_path: is_root,
        });
        next_device_id = next_device_id.saturating_add(1);
    }

    prepared
}

/// Build an IronRDP `Rdpdr` static channel processor for validated opt-in shared folders.
pub fn build_rdpdr_channel(
    folders: &[ValidatedSharedFolder],
    computer_name: &str,
    warnings: &mut Vec<String>,
) -> Result<Rdpdr, String> {
    platform::build_platform_rdpdr_channel(folders, computer_name, warnings)
}

#[cfg(windows)]
mod platform {
    use super::*;
    use ironrdp_rdpdr::RdpdrBackendFactory as _;
    use ironrdp_rdpdr_native::{RedirectedDrive, WindowsRdpdrBackendFactory};

    pub(super) fn build_platform_rdpdr_channel(
        folders: &[ValidatedSharedFolder],
        computer_name: &str,
        warnings: &mut Vec<String>,
    ) -> Result<Rdpdr, String> {
        let mut drives = Vec::with_capacity(folders.len());
        for folder in folders {
            let path = normalize_windows_drive_path(&folder.canonical_path);
            match RedirectedDrive::new(
                folder.device_id,
                folder.display_name.clone(),
                path,
                folder.read_only,
            ) {
                Ok(drive) => drives.push(drive),
                Err(err) => warnings.push(format!(
                    "invalid Windows RDPDR share '{}' ({}): {err}",
                    folder.display_name,
                    folder.canonical_path.display()
                )),
            }
        }

        if drives.is_empty() {
            return Err("no usable Windows RDPDR shared folders".into());
        }
        let factory = WindowsRdpdrBackendFactory::from_drives(drives)
            .map_err(|err| format!("failed to configure Windows RDPDR shares: {err}"))?;
        let initial_drives = factory.initial_drives();
        let product = factory
            .build_rdpdr_backend()
            .map_err(|err| format!("failed to build Windows RDPDR backend: {err}"))?;
        let (backend, _) = product.into_parts();
        Ok(Rdpdr::new(backend, computer_name.to_owned()).with_drives(Some(initial_drives)))
    }

    fn normalize_windows_drive_path(path: &Path) -> PathBuf {
        let raw = path.to_string_lossy();
        // `std::fs::canonicalize` produces verbatim `\\?\C:\...`, whereas `RedirectedDrive`
        // requires a logical drive path `C:\...`.
        if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
            PathBuf::from(format!(r"\\{stripped}"))
        } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            PathBuf::from(stripped)
        } else {
            path.to_path_buf()
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use std::collections::HashMap;

    use super::*;
    use ironrdp_core::impl_as_any;
    use ironrdp_pdu::{PduResult, encode_err};
    use ironrdp_rdpdr::RdpdrBackend;
    use ironrdp_rdpdr::pdu::RdpdrPdu;
    use ironrdp_rdpdr::pdu::efs::{
        AnyIoCtlCode, ClientDriveSetInformationResponse, ClientDriveSetSecurityResponse,
        DecodedDeviceControlRequest, DeviceCloseResponse, DeviceControlRequest,
        DeviceControlResponse, DeviceCreateResponse, DeviceIoResponse, DeviceWriteResponse,
        Information, NtStatus, PrinterIoRequest, ServerDeviceAnnounceResponse,
        ServerDriveIoRequest,
    };
    use ironrdp_rdpdr::pdu::esc::{ScardCall, ScardIoCtlCode};
    use ironrdp_rdpdr::pdu::esp::PortIoRequest;
    use ironrdp_rdpdr_native::backend::NixRdpdrBackend;
    use ironrdp_svc::SvcMessage;

    #[derive(Debug)]
    struct NixShareEntry {
        read_only: bool,
        backend: NixRdpdrBackend,
    }

    #[derive(Debug)]
    struct MultiRootNixRdpdrBackend {
        shares: HashMap<u32, NixShareEntry>,
    }

    impl_as_any!(MultiRootNixRdpdrBackend);

    impl MultiRootNixRdpdrBackend {
        fn target_backend_mut(&mut self, device_id: u32) -> Option<&mut NixShareEntry> {
            self.shares.get_mut(&device_id)
        }
    }

    impl RdpdrBackend for MultiRootNixRdpdrBackend {
        fn reset(&mut self) -> PduResult<()> {
            for entry in self.shares.values_mut() {
                entry.backend.reset()?;
            }
            Ok(())
        }

        fn restore_drive(&mut self, device_id: u32) -> PduResult<()> {
            if let Some(entry) = self.shares.get_mut(&device_id) {
                entry.backend.restore_drive(device_id)?;
            }
            Ok(())
        }

        fn handle_server_device_announce_response(
            &mut self,
            pdu: ServerDeviceAnnounceResponse,
        ) -> PduResult<()> {
            if let Some(entry) = self.shares.get_mut(&pdu.device_id) {
                entry.backend.handle_server_device_announce_response(pdu)?;
            }
            Ok(())
        }

        fn handle_scard_call(
            &mut self,
            _req: DeviceControlRequest<ScardIoCtlCode>,
            _call: ScardCall,
        ) -> PduResult<Vec<SvcMessage>> {
            Ok(Vec::new())
        }

        fn handle_drive_device_control(
            &mut self,
            req: DecodedDeviceControlRequest<AnyIoCtlCode>,
        ) -> PduResult<Vec<SvcMessage>> {
            let device_id = req.request.header.device_id;
            match self.target_backend_mut(device_id) {
                Some(entry) => entry.backend.handle_drive_device_control(req),
                None => Ok(vec![SvcMessage::from(RdpdrPdu::DeviceControlResponse(
                    DeviceControlResponse::new(
                        req.request,
                        NtStatus::from(STATUS_NO_SUCH_DEVICE_CODE),
                        None,
                    ),
                ))]),
            }
        }

        fn handle_printer_io_request(
            &mut self,
            req: PrinterIoRequest,
        ) -> PduResult<Vec<SvcMessage>> {
            Ok(vec![SvcMessage::from(RdpdrPdu::DeviceCloseResponse(
                DeviceCloseResponse {
                    device_io_response: DeviceIoResponse::new(
                        req.into_device_io_request(),
                        NtStatus::NOT_SUPPORTED,
                    ),
                },
            ))])
        }

        fn handle_port_io_request(&mut self, req: PortIoRequest) -> PduResult<Vec<SvcMessage>> {
            Ok(vec![SvcMessage::from(
                req.failure_response(NtStatus::NOT_SUPPORTED),
            )])
        }

        fn handle_drive_io_request(
            &mut self,
            mut req: ServerDriveIoRequest,
        ) -> PduResult<Vec<SvcMessage>> {
            let device_id = drive_request_device_id(&req);
            let Some(entry) = self.shares.get_mut(&device_id) else {
                return Ok(vec![SvcMessage::from(missing_device_response(req)?)]);
            };

            if entry.read_only
                && let Some(blocked) = enforce_read_only_drive_request(&req)?
            {
                return Ok(blocked);
            }

            if entry.read_only
                && let ServerDriveIoRequest::ServerCreateDriveRequest(create) = &mut req
            {
                restrict_maximum_allowed(&mut create.desired_access);
            }
            entry.backend.handle_drive_io_request(req)
        }
    }

    fn drive_request_device_id(req: &ServerDriveIoRequest) -> u32 {
        match req {
            ServerDriveIoRequest::ServerCreateDriveRequest(r) => r.device_io_request.device_id,
            ServerDriveIoRequest::DeviceCloseRequest(r) => r.device_io_request.device_id,
            ServerDriveIoRequest::DeviceReadRequest(r) => r.device_io_request.device_id,
            ServerDriveIoRequest::DeviceWriteRequest(r) => r.device_io_request.device_id,
            ServerDriveIoRequest::DeviceFlushBuffersRequest(r) => r.device_io_request.device_id,
            ServerDriveIoRequest::ServerDriveNotifyChangeDirectoryRequest(r) => {
                r.device_io_request.device_id
            }
            ServerDriveIoRequest::ServerDriveQueryDirectoryRequest(r) => {
                r.device_io_request.device_id
            }
            ServerDriveIoRequest::ServerDriveQueryInformationRequest(r) => {
                r.device_io_request.device_id
            }
            ServerDriveIoRequest::ServerDriveQueryVolumeInformationRequest(r) => {
                r.device_io_request.device_id
            }
            ServerDriveIoRequest::ServerDriveSetInformationRequest(r) => {
                r.device_io_request.device_id
            }
            ServerDriveIoRequest::DeviceControlRequest(r) => r.header.device_id,
            ServerDriveIoRequest::ServerDriveLockControlRequest(r) => r.device_io_request.device_id,
            ServerDriveIoRequest::ServerDriveQuerySecurityRequest(r) => {
                r.device_io_request.device_id
            }
            ServerDriveIoRequest::ServerDriveSetSecurityRequest(r) => r.device_io_request.device_id,
        }
    }

    fn enforce_read_only_drive_request(
        req: &ServerDriveIoRequest,
    ) -> PduResult<Option<Vec<SvcMessage>>> {
        match req {
            ServerDriveIoRequest::DeviceWriteRequest(r) => Ok(Some(vec![SvcMessage::from(
                RdpdrPdu::DeviceWriteResponse(DeviceWriteResponse {
                    device_io_reply: DeviceIoResponse::new(
                        r.device_io_request.clone(),
                        NtStatus::MEDIA_WRITE_PROTECTED,
                    ),
                    length: 0,
                }),
            )])),
            ServerDriveIoRequest::ServerDriveSetInformationRequest(r) => {
                let response =
                    ClientDriveSetInformationResponse::new(r, NtStatus::MEDIA_WRITE_PROTECTED)
                        .map_err(|e| encode_err!(e))?;
                Ok(Some(vec![SvcMessage::from(
                    RdpdrPdu::ClientDriveSetInformationResponse(response),
                )]))
            }
            ServerDriveIoRequest::ServerDriveSetSecurityRequest(r) => {
                let response =
                    ClientDriveSetSecurityResponse::new(r, NtStatus::MEDIA_WRITE_PROTECTED)
                        .map_err(|e| encode_err!(e))?;
                Ok(Some(vec![SvcMessage::from(
                    RdpdrPdu::ClientDriveSetSecurityResponse(response),
                )]))
            }
            ServerDriveIoRequest::ServerCreateDriveRequest(r) => {
                let wants_write = request_implies_write(
                    &r.desired_access,
                    &r.create_options,
                    r.create_disposition,
                );
                if wants_write {
                    Ok(Some(vec![SvcMessage::from(
                        RdpdrPdu::DeviceCreateResponse(DeviceCreateResponse {
                            device_io_reply: DeviceIoResponse::new(
                                r.device_io_request.clone(),
                                NtStatus::MEDIA_WRITE_PROTECTED,
                            ),
                            file_id: 0,
                            information: Information::empty(),
                        }),
                    )]))
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    pub(super) fn build_platform_rdpdr_channel(
        folders: &[ValidatedSharedFolder],
        computer_name: &str,
        _warnings: &mut Vec<String>,
    ) -> Result<Rdpdr, String> {
        let mut shares = HashMap::with_capacity(folders.len());
        let mut initial_drives = Vec::with_capacity(folders.len());
        for folder in folders {
            let root = folder.canonical_path.to_string_lossy().into_owned();
            shares.insert(
                folder.device_id,
                NixShareEntry {
                    read_only: folder.read_only,
                    backend: NixRdpdrBackend::new(root),
                },
            );
            initial_drives.push((folder.device_id, folder.display_name.clone()));
        }
        Ok(Rdpdr::new(
            Box::new(MultiRootNixRdpdrBackend { shares }),
            computer_name.to_owned(),
        )
        .with_drives(Some(initial_drives)))
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::*;

    pub(super) fn build_platform_rdpdr_channel(
        _folders: &[ValidatedSharedFolder],
        _computer_name: &str,
        _warnings: &mut Vec<String>,
    ) -> Result<Rdpdr, String> {
        Err("RDPDR folder redirection is not supported on this platform".into())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
const STATUS_NO_SUCH_DEVICE_CODE: u32 = 0xC000_000E;

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn missing_device_response(
    req: ironrdp_rdpdr::pdu::efs::ServerDriveIoRequest,
) -> ironrdp_pdu::PduResult<ironrdp_rdpdr::pdu::RdpdrPdu> {
    use ironrdp_pdu::encode_err;
    use ironrdp_rdpdr::pdu::RdpdrPdu;
    use ironrdp_rdpdr::pdu::efs::{
        ClientDriveLockControlResponse, ClientDriveNotifyChangeDirectoryResponse,
        ClientDriveQueryDirectoryResponse, ClientDriveQueryInformationResponse,
        ClientDriveQuerySecurityResponse, ClientDriveQueryVolumeInformationResponse,
        ClientDriveSetInformationResponse, ClientDriveSetSecurityResponse, DeviceCloseResponse,
        DeviceControlResponse, DeviceCreateResponse, DeviceFlushBuffersResponse, DeviceIoResponse,
        DeviceReadResponse, DeviceWriteResponse, Information, NtStatus, ServerDriveIoRequest,
    };
    let status = NtStatus::from(STATUS_NO_SUCH_DEVICE_CODE);
    let reply = |header| DeviceIoResponse::new(header, status);
    let pdu = match req {
        ServerDriveIoRequest::ServerCreateDriveRequest(r) => {
            RdpdrPdu::DeviceCreateResponse(DeviceCreateResponse {
                device_io_reply: reply(r.device_io_request),
                file_id: 0,
                information: Information::empty(),
            })
        }
        ServerDriveIoRequest::DeviceCloseRequest(r) => {
            RdpdrPdu::DeviceCloseResponse(DeviceCloseResponse {
                device_io_response: reply(r.device_io_request),
            })
        }
        ServerDriveIoRequest::DeviceReadRequest(r) => {
            RdpdrPdu::DeviceReadResponse(DeviceReadResponse {
                device_io_reply: reply(r.device_io_request),
                read_data: Vec::new(),
            })
        }
        ServerDriveIoRequest::DeviceWriteRequest(r) => {
            RdpdrPdu::DeviceWriteResponse(DeviceWriteResponse {
                device_io_reply: reply(r.device_io_request),
                length: 0,
            })
        }
        ServerDriveIoRequest::DeviceFlushBuffersRequest(r) => {
            RdpdrPdu::DeviceFlushBuffersResponse(DeviceFlushBuffersResponse {
                device_io_response: reply(r.device_io_request),
            })
        }
        ServerDriveIoRequest::ServerDriveQueryDirectoryRequest(r) => {
            RdpdrPdu::ClientDriveQueryDirectoryResponse(ClientDriveQueryDirectoryResponse {
                device_io_reply: reply(r.device_io_request),
                buffer: None,
            })
        }
        ServerDriveIoRequest::ServerDriveQueryInformationRequest(r) => {
            RdpdrPdu::ClientDriveQueryInformationResponse(ClientDriveQueryInformationResponse {
                device_io_response: reply(r.device_io_request),
                buffer: None,
            })
        }
        ServerDriveIoRequest::ServerDriveQueryVolumeInformationRequest(r) => {
            RdpdrPdu::ClientDriveQueryVolumeInformationResponse(
                ClientDriveQueryVolumeInformationResponse {
                    device_io_reply: reply(r.device_io_request),
                    buffer: None,
                },
            )
        }
        ServerDriveIoRequest::ServerDriveSetInformationRequest(r) => {
            RdpdrPdu::ClientDriveSetInformationResponse(
                ClientDriveSetInformationResponse::new(&r, status).map_err(|e| encode_err!(e))?,
            )
        }
        ServerDriveIoRequest::DeviceControlRequest(r) => {
            RdpdrPdu::DeviceControlResponse(DeviceControlResponse::new(r, status, None))
        }
        ServerDriveIoRequest::ServerDriveLockControlRequest(r) => {
            RdpdrPdu::ClientDriveLockControlResponse(ClientDriveLockControlResponse {
                device_io_reply: reply(r.device_io_request),
            })
        }
        ServerDriveIoRequest::ServerDriveQuerySecurityRequest(r) => {
            RdpdrPdu::ClientDriveQuerySecurityResponse(ClientDriveQuerySecurityResponse {
                device_io_response: reply(r.device_io_request),
                security_descriptor: None,
            })
        }
        ServerDriveIoRequest::ServerDriveSetSecurityRequest(r) => {
            RdpdrPdu::ClientDriveSetSecurityResponse(
                ClientDriveSetSecurityResponse::new(&r, status).map_err(|e| encode_err!(e))?,
            )
        }
        ServerDriveIoRequest::ServerDriveNotifyChangeDirectoryRequest(r) => {
            RdpdrPdu::ClientDriveNotifyChangeDirectoryResponse(
                ClientDriveNotifyChangeDirectoryResponse {
                    device_io_reply: reply(r.device_io_request),
                    buffer: Vec::new(),
                },
            )
        }
    };
    Ok(pdu)
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn restrict_maximum_allowed(access: &mut DesiredAccess) {
    if access.contains(DesiredAccess::MAXIMUM_ALLOWED) {
        access.remove(DesiredAccess::MAXIMUM_ALLOWED);
        access.insert(DesiredAccess::GENERIC_READ);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn request_implies_write(
    desired_access: &DesiredAccess,
    create_options: &CreateOptions,
    create_disposition: CreateDisposition,
) -> bool {
    desired_access.intersects(
        DesiredAccess::FILE_WRITE_DATA_OR_FILE_ADD_FILE
            | DesiredAccess::FILE_APPEND_DATA_OR_FILE_ADD_SUBDIRECTORY
            | DesiredAccess::FILE_WRITE_EA
            | DesiredAccess::FILE_WRITE_ATTRIBUTES
            | DesiredAccess::FILE_DELETE_CHILD
            | DesiredAccess::WRITE_DAC
            | DesiredAccess::WRITE_OWNER
            | DesiredAccess::ACCESS_SYSTEM_SECURITY
            | DesiredAccess::DELETE
            | DesiredAccess::GENERIC_WRITE
            | DesiredAccess::GENERIC_ALL,
    ) || create_options.contains(CreateOptions::FILE_DELETE_ON_CLOSE)
        || matches!(
            create_disposition,
            CreateDisposition::FILE_CREATE
                | CreateDisposition::FILE_SUPERSEDE
                | CreateDisposition::FILE_OVERWRITE
                | CreateDisposition::FILE_OVERWRITE_IF
                | CreateDisposition::FILE_OPEN_IF
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn invalid_windows_share_does_not_disable_valid_sibling() {
        let directory = tempfile::tempdir().unwrap();
        let valid = ValidatedSharedFolder {
            device_id: 100,
            display_name: "valid".into(),
            canonical_path: std::fs::canonicalize(directory.path()).unwrap(),
            read_only: true,
            is_root_path: false,
        };
        let invalid = ValidatedSharedFolder {
            device_id: 101,
            display_name: "invalid".into(),
            canonical_path: PathBuf::from("relative-path"),
            read_only: true,
            is_root_path: false,
        };
        let mut warnings = Vec::new();
        assert!(build_rdpdr_channel(&[invalid, valid], "fixture", &mut warnings).is_ok());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("invalid"));
    }

    #[test]
    fn missing_device_read_completes_with_read_response_and_restricts_maximum_allowed() {
        use ironrdp_rdpdr::pdu::RdpdrPdu;
        use ironrdp_rdpdr::pdu::efs::{
            DeviceIoRequest, DeviceReadRequest, MajorFunction, MinorFunction, ServerDriveIoRequest,
        };
        let request = DeviceIoRequest {
            device_id: 999,
            file_id: 1,
            completion_id: 42,
            major_function: MajorFunction::Read,
            minor_function: MinorFunction::from(0),
        };
        let response =
            missing_device_response(ServerDriveIoRequest::DeviceReadRequest(DeviceReadRequest {
                device_io_request: request,
                length: 16,
                offset: 0,
            }))
            .unwrap();
        assert!(
            matches!(response, RdpdrPdu::DeviceReadResponse(reply) if reply.read_data.is_empty())
        );
        let mut access = DesiredAccess::MAXIMUM_ALLOWED;
        restrict_maximum_allowed(&mut access);
        assert_eq!(access, DesiredAccess::GENERIC_READ);
    }

    #[test]
    fn validates_share_names_missing_dirs_files_and_root_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("not-a-dir.txt");
        std::fs::write(&file_path, b"hello").unwrap();
        let sub_dir = dir.path().join("projects");
        std::fs::create_dir(&sub_dir).unwrap();

        let rules = vec![
            SharedFolderRule {
                name: "".into(),
                local_path: sub_dir.to_string_lossy().into_owned(),
                read_only: true,
            },
            SharedFolderRule {
                name: "bad/name".into(),
                local_path: sub_dir.to_string_lossy().into_owned(),
                read_only: true,
            },
            SharedFolderRule {
                name: "nul\0name".into(),
                local_path: sub_dir.to_string_lossy().into_owned(),
                read_only: true,
            },
            SharedFolderRule {
                name: "missing".into(),
                local_path: dir
                    .path()
                    .join("does-not-exist")
                    .to_string_lossy()
                    .into_owned(),
                read_only: false,
            },
            SharedFolderRule {
                name: "file_not_dir".into(),
                local_path: file_path.to_string_lossy().into_owned(),
                read_only: false,
            },
            SharedFolderRule {
                name: "Work".into(),
                local_path: sub_dir.to_string_lossy().into_owned(),
                read_only: true,
            },
            SharedFolderRule {
                name: "work".into(),
                local_path: sub_dir.to_string_lossy().into_owned(),
                read_only: false,
            },
        ];

        let prepared = prepare_shared_folders(&rules);
        assert_eq!(prepared.valid.len(), 1);
        assert_eq!(prepared.valid[0].display_name, "Work");
        assert!(prepared.valid[0].read_only);
        assert!(!prepared.valid[0].is_root_path);
        // Five invalid/duplicate rules must produce explicit warnings without failing.
        assert_eq!(prepared.warnings.len(), 6);
    }

    #[test]
    fn read_only_create_filter_blocks_open_if_and_write_flags_while_allowing_plain_read() {
        assert!(request_implies_write(
            &DesiredAccess::GENERIC_READ,
            &CreateOptions::empty(),
            CreateDisposition::FILE_OPEN_IF,
        ));
        assert!(request_implies_write(
            &DesiredAccess::GENERIC_WRITE,
            &CreateOptions::empty(),
            CreateDisposition::FILE_OPEN,
        ));
        assert!(request_implies_write(
            &DesiredAccess::GENERIC_READ,
            &CreateOptions::FILE_DELETE_ON_CLOSE,
            CreateDisposition::FILE_OPEN,
        ));
        assert!(!request_implies_write(
            &DesiredAccess::GENERIC_READ,
            &CreateOptions::empty(),
            CreateDisposition::FILE_OPEN,
        ));
    }

    #[test]
    fn root_path_detector_handles_unix_windows_and_unc_roots() {
        assert!(is_root_shared_path_str("/"));
        assert!(is_root_shared_path_str(r"C:\"));
        assert!(is_root_shared_path_str("C:"));
        assert!(is_root_shared_path_str("D:/"));
        assert!(is_root_shared_path_str(r"\\fileserver\share"));

        assert!(!is_root_shared_path_str("/home/alice/projects"));
        assert!(!is_root_shared_path_str(r"C:\Users\alice\Documents"));
        assert!(!is_root_shared_path_str(r"\\fileserver\share\subfolder"));
    }
}
