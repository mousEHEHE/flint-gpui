//! The local socket between the bridge and the app. Only programs of the same user reach it.
//!
//! A lock file says whether a flint is alive: the system lets go of the lock when a process
//! dies, so what a crash left behind can be told from the socket of a running app.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
pub use unix::{connect, Listener, Stream};
#[cfg(windows)]
pub use windows_pipe::{connect, Listener, Stream};

const LOCK_FILE: &str = "lock";
const LOCK_TRIES: u32 = 10;
const LOCK_PAUSE: Duration = Duration::from_millis(30);

fn take_lock(dir: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    let file = options.open(dir.join(LOCK_FILE))?;
    // A flint that is just quitting, and a program it is just starting, hold on for a moment.
    for _ in 0..LOCK_TRIES {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => std::thread::sleep(LOCK_PAUSE),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        "another running flint already serves coding agents",
    ))
}

#[cfg(unix)]
mod unix {
    use std::fs::{DirBuilder, File, Permissions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
    use std::path::{Path, PathBuf};

    use tokio::net::UnixListener;
    pub use tokio::net::UnixStream as Stream;

    const SOCKET_FILE: &str = "flint.sock";

    pub struct Listener {
        listener: UnixListener,
        path: PathBuf,
        /// Let go of after the socket file is gone.
        _lock: File,
    }

    impl Listener {
        pub fn bind(dir: &Path) -> io::Result<Self> {
            make_private_dir(dir)?;
            let lock = super::take_lock(dir)?;
            let path = dir.join(SOCKET_FILE);
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let listener = UnixListener::bind(&path)?;
            std::fs::set_permissions(&path, Permissions::from_mode(0o600))?;
            Ok(Self {
                listener,
                path,
                _lock: lock,
            })
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            let (stream, _) = self.listener.accept().await?;
            check_peer(&stream)?;
            Ok(stream)
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub async fn connect(dir: &Path) -> io::Result<Stream> {
        let stream = Stream::connect(dir.join(SOCKET_FILE)).await?;
        check_peer(&stream)?;
        Ok(stream)
    }

    fn check_peer(stream: &Stream) -> io::Result<()> {
        if stream.peer_cred()?.uid() == own_user() {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the other side belongs to another user",
        ))
    }

    fn make_private_dir(dir: &Path) -> io::Result<()> {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let found = std::fs::symlink_metadata(dir)?;
        if !found.is_dir() || found.uid() != own_user() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the folder of the socket is not a folder of this user",
            ));
        }
        std::fs::set_permissions(dir, Permissions::from_mode(0o700))
    }

    fn own_user() -> u32 {
        // SAFETY: takes nothing and always succeeds.
        unsafe { libc::geteuid() }
    }
}

#[cfg(windows)]
mod windows_pipe {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
    use windows::core::w;
    use windows::Win32::Foundation::{LocalFree, ERROR_PIPE_BUSY, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

    /// Holds the name of the pipe. Pipe names are open to every user, so ours is random and
    /// written where only this user reads: nobody else can wait for the bridge under it.
    const NAME_FILE: &str = "pipe";

    pub trait Both: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin {}
    impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> Both for T {}
    pub type Stream = Box<dyn Both>;

    pub struct Listener {
        waiting: NamedPipeServer,
        name: String,
        name_file: PathBuf,
        _lock: File,
    }

    impl Listener {
        pub fn bind(dir: &Path) -> io::Result<Self> {
            std::fs::create_dir_all(dir)?;
            let lock = super::take_lock(dir)?;
            let name = format!(r"\\.\pipe\flint-mcp-{}", uuid::Uuid::new_v4().simple());
            let waiting = create(&name, true)?;
            let name_file = dir.join(NAME_FILE);
            std::fs::write(&name_file, &name)?;
            Ok(Self {
                waiting,
                name,
                name_file,
                _lock: lock,
            })
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            self.waiting.connect().await?;
            let next = create(&self.name, false)?;
            Ok(Box::new(std::mem::replace(&mut self.waiting, next)))
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.name_file);
        }
    }

    /// Full access for the owner of the pipe and nobody else.
    fn create(name: &str, is_first: bool) -> io::Result<NamedPipeServer> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the text is a constant, and `descriptor` outlives the call.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:P(A;;GA;;;OW)"),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }
        .map_err(io::Error::other)?;
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let attributes: *mut SECURITY_ATTRIBUTES = &mut attributes;
        // SAFETY: the attributes and the descriptor live until the call is over, and the
        // descriptor is freed once.
        unsafe {
            let pipe = ServerOptions::new()
                .first_pipe_instance(is_first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(name, attributes.cast::<c_void>());
            let _ = LocalFree(HLOCAL(descriptor.0));
            pipe
        }
    }

    pub async fn connect(dir: &Path) -> io::Result<Stream> {
        let name = std::fs::read_to_string(dir.join(NAME_FILE))?;
        loop {
            match ClientOptions::new().open(&name) {
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                pipe => return Ok(Box::new(pipe?)),
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt as _};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn only_the_owner_can_reach_the_socket() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join("mcp");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut listener = Listener::bind(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("flint.sock")), 0o600);

        let (client, server) = tokio::join!(connect(&dir), listener.accept());
        client.unwrap().write_all(b"hi").await.unwrap();
        let mut text = String::new();
        server.unwrap().read_to_string(&mut text).await.unwrap();
        assert_eq!(text, "hi");

        drop(listener);
        assert!(!dir.join("flint.sock").exists());
        assert!(connect(&dir).await.is_err());
    }

    #[tokio::test]
    async fn a_socket_from_a_crash_is_replaced_and_a_live_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("flint.sock");
        // Dropping the std listener leaves its file, as a crash does.
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        assert!(socket.exists());

        let first = Listener::bind(dir.path()).unwrap();
        assert!(connect(dir.path()).await.is_ok());
        let second = Listener::bind(dir.path()).err().unwrap();
        assert_eq!(second.kind(), io::ErrorKind::AddrInUse);
        assert!(connect(dir.path()).await.is_ok());

        drop(first);
        assert!(Listener::bind(dir.path()).is_ok());
    }

    #[tokio::test]
    async fn a_link_or_a_path_too_long_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        symlink(dir.path(), &link).unwrap();
        let refused = Listener::bind(&link).err().unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        assert!(Listener::bind(&dir.path().join("x".repeat(120))).is_err());
    }
}
