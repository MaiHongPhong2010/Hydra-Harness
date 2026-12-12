//! Immutable, named D3D11 NV12 frames shared between hardware devices on one adapter.

use std::{
    io,
    os::windows::io::{FromRawHandle, OwnedHandle},
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::{
    core::{Interface, PCWSTR},
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN},
            Direct3D11::{
                D3D11CreateDevice, ID3D11Asynchronous, ID3D11Device, ID3D11Device1,
                ID3D11DeviceContext, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET,
                D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
                D3D11_QUERY_DESC, D3D11_QUERY_EVENT, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX,
                D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
            },
            Dxgi::{
                Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
                CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
                IDXGIKeyedMutex, IDXGIResource1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
                DXGI_SHARED_RESOURCE_READ,
            },
        },
    },
};

const PREFIX: &str = "Local\\hydra-frame-";
const MAX_DIMENSION: u32 = 8192;
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_secs(1);
const RETIRED_KEY: u64 = 2;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn native(error: windows::core::Error) -> io::Error {
    io::Error::other(format!("D3D11 shared texture failed: {error}"))
}

fn dimensions(width: u32, height: u32) -> io::Result<usize> {
    if width == 0
        || height == 0
        || width % 2 != 0
        || height % 2 != 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
    {
        return Err(invalid("invalid shared texture dimensions"));
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_add(pixels / 2))
        .filter(|bytes| *bytes <= MAX_FRAME_BYTES)
        .ok_or_else(|| invalid("shared texture exceeds the frame byte limit"))
}

fn luid_parts(text: &str) -> io::Result<(u32, u32)> {
    let parse = |part: &str| {
        if part.is_empty()
            || part.len() > 8
            || (part.len() > 1 && part.starts_with('0'))
            || !part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return None;
        }
        u32::from_str_radix(part, 16).ok()
    };
    let (high, low) = text
        .split_once(':')
        .ok_or_else(|| invalid("invalid adapter LUID"))?;
    parse(high)
        .zip(parse(low))
        .ok_or_else(|| invalid("invalid adapter LUID"))
}

fn valid_name(name: &str) -> bool {
    name.strip_prefix(PREFIX).is_some_and(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn descriptor(width: u32, height: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0)
            as u32,
    }
}

fn texture_desc(texture: &ID3D11Texture2D) -> D3D11_TEXTURE2D_DESC {
    let mut result = D3D11_TEXTURE2D_DESC::default();
    // The COM call writes one initialized descriptor through this live pointer.
    unsafe { texture.GetDesc(&mut result) };
    result
}

fn same_size(desc: &D3D11_TEXTURE2D_DESC, width: u32, height: u32) -> bool {
    desc.Width == width
        && desc.Height == height
        && desc.MipLevels == 1
        && desc.ArraySize == 1
        && desc.Format == DXGI_FORMAT_NV12
        && desc.SampleDesc.Count == 1
        && desc.SampleDesc.Quality == 0
}

struct Key<'a> {
    mutex: &'a IDXGIKeyedMutex,
    next: u64,
    failure_key: u64,
    released: bool,
}

impl<'a> Key<'a> {
    fn acquire(
        mutex: &'a IDXGIKeyedMutex,
        key: u64,
        next: u64,
        failure_key: u64,
        timeout: Duration,
    ) -> io::Result<Self> {
        let milliseconds = u32::try_from(timeout.as_millis())
            .ok()
            .filter(|value| *value < u32::MAX)
            .ok_or_else(|| invalid("invalid shared texture lock deadline"))?;
        // AcquireSync also returns positive WAIT_TIMEOUT/WAIT_ABANDONED values.
        // The generated Result wrapper accepts those, so require S_OK explicitly.
        let result = unsafe { (mutex.vtable().AcquireSync)(mutex.as_raw(), key, milliseconds) };
        if result.0 == 0x102 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "shared texture lock timed out",
            ));
        }
        if result.0 != 0 {
            return Err(io::Error::other(format!(
                "shared texture lock unavailable: {result:?}"
            )));
        }
        Ok(Self {
            mutex,
            next,
            failure_key,
            released: false,
        })
    }

    fn release(mut self) -> io::Result<()> {
        // This guard alone owns the key and releases it once, including error paths.
        let result = unsafe { self.mutex.ReleaseSync(self.next) };
        self.released = true;
        result.map_err(native)
    }
}

impl Drop for Key<'_> {
    fn drop(&mut self) {
        if !self.released {
            // Sources retire. Destinations return to their API-owned writable key.
            let _ = unsafe { self.mutex.ReleaseSync(self.failure_key) };
        }
    }
}

/// A hardware device whose immediate context is serialized across callers.
pub struct Device {
    device: ID3D11Device,
    context: Mutex<ID3D11DeviceContext>,
    luid: String,
}

impl Device {
    /// Create a hardware device on Windows' default adapter. No software fallback is used.
    pub fn hardware() -> io::Result<Self> {
        Self::open(None)
    }

    /// Create the producer or receiver on the adapter named by its canonical LUID.
    pub fn for_adapter(luid: &str) -> io::Result<Self> {
        let (high, low) = luid_parts(luid)?;
        // The factory and enumerated adapters remain live until device creation finishes.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(native)?;
        let mut index = 0;
        loop {
            let adapter = match unsafe { factory.EnumAdapters1(index) } {
                Ok(adapter) => adapter,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "shared texture adapter is unavailable",
                    ));
                }
                Err(error) => return Err(native(error)),
            };
            let desc = unsafe { adapter.GetDesc1() }.map_err(native)?;
            if desc.AdapterLuid.HighPart as u32 == high && desc.AdapterLuid.LowPart == low {
                return Self::open(Some(adapter.cast().map_err(native)?));
            }
            index += 1;
        }
    }

    fn open(adapter: Option<IDXGIAdapter>) -> io::Result<Self> {
        let mut device = None;
        let mut context = None;
        // The default hardware driver and explicit adapter have different required driver tags.
        unsafe {
            D3D11CreateDevice(
                adapter.as_ref(),
                if adapter.is_some() {
                    D3D_DRIVER_TYPE_UNKNOWN
                } else {
                    D3D_DRIVER_TYPE_HARDWARE
                },
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(native)?;
        let device = device.ok_or_else(|| io::Error::other("D3D11 returned no device"))?;
        let dxgi: IDXGIDevice = device.cast().map_err(native)?;
        let adapter: IDXGIAdapter1 = unsafe { dxgi.GetAdapter() }
            .map_err(native)?
            .cast()
            .map_err(native)?;
        let desc = unsafe { adapter.GetDesc1() }.map_err(native)?;
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "shared textures require a hardware adapter",
            ));
        }
        Ok(Self {
            device,
            context: Mutex::new(
                context.ok_or_else(|| io::Error::other("D3D11 returned no immediate context"))?,
            ),
            luid: format!(
                "{:x}:{:x}",
                desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
            ),
        })
    }

    /// Return the adapter identity using unsigned hexadecimal high and low parts.
    pub fn luid(&self) -> String {
        self.luid.clone()
    }

    /// Borrow the device for a native texture producer or the WebView2 texture stream.
    pub fn native_device(&self) -> &ID3D11Device {
        &self.device
    }

    fn allocate(&self, width: u32, height: u32) -> io::Result<ID3D11Texture2D> {
        dimensions(width, height)?;
        let mut texture = None;
        unsafe {
            self.device
                .CreateTexture2D(&descriptor(width, height), None, Some(&mut texture))
        }
        .map_err(native)?;
        texture.ok_or_else(|| io::Error::other("D3D11 returned no texture"))
    }

    /// Upload tightly packed NV12 bytes and publish a single immutable frame.
    /// Keep the frame alive until the presentation host settles its delivery.
    pub fn create(&self, width: u32, height: u32, nv12: &[u8]) -> io::Result<Frame> {
        if nv12.len() != dimensions(width, height)? {
            return Err(invalid(
                "shared texture NV12 byte count does not match dimensions",
            ));
        }
        let texture = self.allocate(width, height)?;
        let mutex: IDXGIKeyedMutex = texture.cast().map_err(native)?;
        let key = Key::acquire(&mutex, 0, 1, RETIRED_KEY, DEFAULT_LOCK_TIMEOUT)?;
        let context = self
            .context
            .lock()
            .map_err(|_| io::Error::other("D3D11 context unavailable"))?;
        // Dimensions and tightly packed byte count bound every row read by UpdateSubresource.
        unsafe {
            context.UpdateSubresource(&texture, 0, None, nv12.as_ptr().cast(), width, 0);
            context.Flush();
            self.device.GetDeviceRemovedReason().map_err(native)?;
        }
        key.release()?;
        Frame::publish(texture, width, height)
    }

    /// Copy a completed NV12 texture from this device into a new shared immutable frame.
    /// The caller finishes and synchronizes its native producer before calling this method.
    pub fn copy_from(&self, source: &ID3D11Texture2D) -> io::Result<Frame> {
        let desc = texture_desc(source);
        dimensions(desc.Width, desc.Height)?;
        if !same_size(&desc, desc.Width, desc.Height)
            || unsafe { source.GetDevice() }.map_err(native)? != self.device
        {
            return Err(invalid(
                "native texture must be single-sample NV12 on this device",
            ));
        }
        let texture = self.allocate(desc.Width, desc.Height)?;
        let mutex: IDXGIKeyedMutex = texture.cast().map_err(native)?;
        let key = Key::acquire(&mutex, 0, 1, RETIRED_KEY, DEFAULT_LOCK_TIMEOUT)?;
        let context = self
            .context
            .lock()
            .map_err(|_| io::Error::other("D3D11 context unavailable"))?;
        unsafe {
            context.CopyResource(&texture, source);
            context.Flush();
            self.device.GetDeviceRemovedReason().map_err(native)?;
        }
        key.release()?;
        Frame::publish(texture, desc.Width, desc.Height)
    }

    fn open_frame(&self, name: &str, width: u32, height: u32) -> io::Result<ID3D11Texture2D> {
        dimensions(width, height)?;
        if !valid_name(name) {
            return Err(invalid("invalid shared texture name"));
        }
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let device: ID3D11Device1 = self.device.cast().map_err(native)?;
        let texture: ID3D11Texture2D = unsafe {
            device.OpenSharedResourceByName(PCWSTR(name.as_ptr()), DXGI_SHARED_RESOURCE_READ.0)
        }
        .map_err(native)?;
        let desc = texture_desc(&texture);
        if !same_size(&desc, width, height)
            || desc.Usage != D3D11_USAGE_DEFAULT
            || desc.CPUAccessFlags != 0
            || desc.MiscFlags != descriptor(width, height).MiscFlags
        {
            return Err(invalid(
                "shared texture does not match the announced NV12 frame",
            ));
        }
        Ok(texture)
    }

    /// Copy one immutable shared frame into a native NV12 texture on this device.
    /// The caller owns the destination's writable interval using keyed-mutex key zero.
    /// This completes the GPU copy and returns that key to zero before PresentTexture.
    pub fn copy_into(
        &self,
        name: &str,
        width: u32,
        height: u32,
        target: &ID3D11Texture2D,
    ) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_millis(50);
        dimensions(width, height)?;
        if !same_size(&texture_desc(target), width, height)
            || unsafe { target.GetDevice() }.map_err(native)? != self.device
        {
            return Err(invalid(
                "target texture must be single-sample NV12 on this device",
            ));
        }
        let source = self.open_frame(name, width, height)?;
        let mutex: IDXGIKeyedMutex = source.cast().map_err(native)?;
        let key = Key::acquire(
            &mutex,
            1,
            RETIRED_KEY,
            RETIRED_KEY,
            deadline.saturating_duration_since(Instant::now()),
        )?;
        let target_mutex: IDXGIKeyedMutex = target.cast().map_err(native)?;
        let target_key = Key::acquire(
            &target_mutex,
            0,
            0,
            0,
            deadline.saturating_duration_since(Instant::now()),
        )?;
        let context = self
            .context
            .try_lock()
            .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "D3D11 context is busy"))?;
        let mut query = None;
        unsafe {
            self.device.CreateQuery(
                &D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                },
                Some(&mut query),
            )
        }
        .map_err(native)?;
        let query = query.ok_or_else(|| io::Error::other("D3D11 returned no completion query"))?;
        let asynchronous: ID3D11Asynchronous = query.cast().map_err(native)?;
        unsafe {
            context.CopyResource(target, &source);
            context.End(&query);
            context.Flush();
        }
        loop {
            let mut completed = 0u32;
            // S_FALSE is positive and means pending, so inspect the HRESULT itself.
            let result = unsafe {
                (context.vtable().GetData)(
                    context.as_raw(),
                    asynchronous.as_raw(),
                    (&mut completed as *mut u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                    0,
                )
            };
            if result.0 == 0 && completed != 0 {
                break;
            }
            if result.is_err() {
                return Err(native(result.into()));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "shared texture GPU copy timed out",
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        unsafe { self.device.GetDeviceRemovedReason() }.map_err(native)?;
        target_key.release()?;
        key.release()
    }

    /// Read a published frame exactly once through the matching adapter.
    pub fn read(&self, name: &str, width: u32, height: u32) -> io::Result<Vec<u8>> {
        self.read_with_timeout(name, width, height, DEFAULT_LOCK_TIMEOUT)
    }

    /// Read with a caller-owned bounded mutex deadline. Zero tests the key immediately.
    pub fn read_with_timeout(
        &self,
        name: &str,
        width: u32,
        height: u32,
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        let bytes = dimensions(width, height)?;
        let texture = self.open_frame(name, width, height)?;
        let mutex: IDXGIKeyedMutex = texture.cast().map_err(native)?;
        let key = Key::acquire(&mutex, 1, RETIRED_KEY, RETIRED_KEY, timeout)?;
        let mut desc = descriptor(width, height);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut staging = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut staging)) }.map_err(native)?;
        let staging =
            staging.ok_or_else(|| io::Error::other("D3D11 returned no staging texture"))?;
        let context = self
            .context
            .lock()
            .map_err(|_| io::Error::other("D3D11 context unavailable"))?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context.CopyResource(&staging, &texture);
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(native)?;
        }
        let read = (|| {
            let row_bytes = width as usize;
            if mapped.pData.is_null() || (mapped.RowPitch as usize) < row_bytes {
                return Err(io::Error::other("D3D11 returned an invalid mapped row"));
            }
            let mut pixels = Vec::with_capacity(bytes);
            for row in 0..(height as usize + height as usize / 2) {
                // Map keeps each pitched row readable until Unmap below.
                let source = unsafe {
                    std::slice::from_raw_parts(
                        mapped
                            .pData
                            .cast::<u8>()
                            .add(row * mapped.RowPitch as usize),
                        row_bytes,
                    )
                };
                pixels.extend_from_slice(source);
            }
            Ok(pixels)
        })();
        unsafe { context.Unmap(&staging, 0) };
        key.release()?;
        read
    }
}

/// Keeps the immutable GPU allocation and non-inheritable NT handle alive through settlement.
/// Dropping the last frame closes its named handle. Every frame is consumed at most once.
pub struct Frame {
    _texture: ID3D11Texture2D,
    _handle: OwnedHandle,
    name: String,
    width: u32,
    height: u32,
}

impl Frame {
    fn publish(texture: ID3D11Texture2D, width: u32, height: u32) -> io::Result<Self> {
        let name = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let resource: IDXGIResource1 = texture.cast().map_err(native)?;
        // Default security uses the creator's token. The handle cannot be inherited.
        let handle = unsafe {
            resource.CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0, PCWSTR(wide.as_ptr()))
        }
        .map_err(native)?;
        if handle.is_invalid() {
            return Err(io::Error::other("DXGI returned an invalid shared handle"));
        }
        Ok(Self {
            _texture: texture,
            _handle: unsafe { OwnedHandle::from_raw_handle(handle.0) },
            name,
            width,
            height,
        })
    }

    /// Opaque local name sent only over the private Desktop transport.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Width in texels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in texels.
    pub fn height(&self) -> u32 {
        self.height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_noncanonical_names_and_unbounded_frames_before_native_calls() {
        for name in [
            "",
            "Global\\hydra-frame-00000000000000000000000000000000",
            "Local\\hydra-frame-X0000000000000000000000000000000",
            "Local\\hydra-frame-00000000000000000000000000000000\\other",
        ] {
            assert!(!valid_name(name));
        }
        assert!(valid_name(
            "Local\\hydra-frame-0123456789abcdef0123456789abcdef"
        ));
        for luid in ["", "0:01", "A:b", "-1:0", "0:100000000", "0:0:0"] {
            assert!(luid_parts(luid).is_err());
        }
        assert_eq!(luid_parts("ffffffff:0").unwrap(), (u32::MAX, 0));
        assert!(dimensions(0, 1).is_err());
        assert!(dimensions(8193, 1).is_err());
        assert!(dimensions(8192, 8192).is_err());
        assert!(dimensions(3, 2).is_err());
        assert_eq!(dimensions(6, 10).unwrap(), 90);
        fn send_sync<T: Send + Sync>() {}
        send_sync::<Device>();
        send_sync::<Frame>();
    }

    #[test]
    #[ignore = "requires a hardware D3D11 adapter"]
    fn hardware_frame_crosses_devices_preserves_pitched_rows_and_is_consumed_once() {
        let producer = Device::hardware().unwrap();
        let receiver = Device::for_adapter(&producer.luid()).unwrap();
        let pixels: Vec<u8> = (0..6 * 10 * 3 / 2)
            .map(|index| (index * 17) as u8)
            .collect();
        let frame = producer.create(6, 10, &pixels).unwrap();
        assert!(receiver.read(frame.name(), 2, 10).is_err());
        assert_eq!(receiver.read(frame.name(), 6, 10).unwrap(), pixels);
        assert_eq!(
            receiver
                .read_with_timeout(frame.name(), 6, 10, Duration::ZERO)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        let name = frame.name().to_owned();
        drop(frame);
        assert!(receiver.read(&name, 6, 10).is_err());
        assert!(producer.create(2, 2, &[0; 3]).is_err());
    }

    #[test]
    #[ignore = "requires a hardware D3D11 adapter"]
    fn native_gpu_copy_preserves_nv12_and_returns_the_texture_stream_target_key() {
        let producer = Device::hardware().unwrap();
        let receiver = Device::for_adapter(&producer.luid()).unwrap();
        let pixels: Vec<u8> = (0..6 * 10 * 3 / 2)
            .map(|index| (index * 31) as u8)
            .collect();
        let source = producer.create(6, 10, &pixels).unwrap();
        let target = receiver.allocate(6, 10).unwrap();
        let wrong_size = receiver.allocate(2, 2).unwrap();
        assert!(receiver
            .copy_into(source.name(), 6, 10, &wrong_size)
            .is_err());
        receiver.copy_into(source.name(), 6, 10, &target).unwrap();
        assert_eq!(
            receiver
                .read_with_timeout(source.name(), 6, 10, Duration::ZERO)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        let mutex: IDXGIKeyedMutex = target.cast().unwrap();
        let key = Key::acquire(&mutex, 0, 0, 0, Duration::ZERO).unwrap();
        let forwarded = receiver.copy_from(&target).unwrap();
        key.release().unwrap();
        assert_eq!(producer.read(forwarded.name(), 6, 10).unwrap(), pixels);
    }
}
