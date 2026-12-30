//! What can go wrong.

use windows::{
    Win32::{
        Foundation::{
            E_ACCESSDENIED, ERROR_BUSY, ERROR_DEVICE_IN_USE, ERROR_DEVICE_NOT_CONNECTED,
            ERROR_SHARING_VIOLATION,
        },
        Media::{
            Audio::{
                AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED,
                AUDCLNT_E_EXCLUSIVE_MODE_ONLY, AUDCLNT_E_RESOURCES_INVALIDATED,
                AUDCLNT_E_SERVICE_NOT_RUNNING,
            },
            MediaFoundation::{
                MF_E_ATTRIBUTENOTFOUND, MF_E_HW_MFT_FAILED_START_STREAMING, MF_E_NOT_FOUND,
                MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED, MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED,
            },
        },
    },
    core::{Error, HRESULT},
};

/// Why a camera, a microphone or a loudspeaker cannot be used now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DeviceError {
    /// There is none, or it was unplugged.
    #[error("there is no such device")]
    Missing,
    /// Another program uses it alone.
    #[error("another program uses the device")]
    Busy,
    /// The privacy settings of Windows forbid it.
    #[error("Windows does not allow the use of the device")]
    Denied,
    /// Windows uses another device by default now. Opening it again gives that one.
    #[error("another device is the default now")]
    Changed,
    /// Windows has not answered for a while. The device may still begin to work.
    #[error("the device does not answer")]
    Stuck,
    /// It works, but Windows plays nothing on it: its volume is zero.
    #[error("the volume of the device is zero")]
    Silent,
    /// Anything else, with the code of Windows.
    #[error("the device failed with {0:#x}")]
    Failed(i32),
}

impl From<Error> for DeviceError {
    fn from(error: Error) -> Self {
        // `ERROR_NOT_FOUND`: there is no default device.
        const NOT_FOUND: HRESULT = HRESULT(0x8007_0490_u32.cast_signed());
        let code = error.code();
        let is = |known: &[HRESULT]| known.contains(&code);
        if is(&[E_ACCESSDENIED]) {
            Self::Denied
        } else if is(&[
            MF_E_HW_MFT_FAILED_START_STREAMING,
            MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED,
            AUDCLNT_E_DEVICE_IN_USE,
            AUDCLNT_E_EXCLUSIVE_MODE_ONLY,
            ERROR_BUSY.to_hresult(),
            ERROR_DEVICE_IN_USE.to_hresult(),
            ERROR_SHARING_VIOLATION.to_hresult(),
        ]) {
            Self::Busy
        } else if is(&[
            NOT_FOUND,
            MF_E_NOT_FOUND,
            MF_E_ATTRIBUTENOTFOUND,
            MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED,
            AUDCLNT_E_DEVICE_INVALIDATED,
            AUDCLNT_E_RESOURCES_INVALIDATED,
            AUDCLNT_E_SERVICE_NOT_RUNNING,
            ERROR_DEVICE_NOT_CONNECTED.to_hresult(),
        ]) {
            Self::Missing
        } else {
            Self::Failed(code.0)
        }
    }
}

/// Why pictures cannot be encoded, decoded or shown.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CodecError {
    /// This computer has no codec for it.
    #[error("this computer has no such codec")]
    Missing,
    /// The codec took no picture or gave none for too long.
    #[error("the codec does not answer")]
    Stuck,
    /// Something in Windows failed.
    #[error("the codec failed: {0}")]
    Failed(#[from] Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reasons_a_user_can_do_something_about_are_told_apart() {
        let of = |code: HRESULT| DeviceError::from(Error::from_hresult(code));
        assert_eq!(of(E_ACCESSDENIED), DeviceError::Denied);
        assert_eq!(of(MF_E_HW_MFT_FAILED_START_STREAMING), DeviceError::Busy);
        assert_eq!(of(MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED), DeviceError::Busy);
        assert_eq!(of(AUDCLNT_E_DEVICE_IN_USE), DeviceError::Busy);
        assert_eq!(of(AUDCLNT_E_DEVICE_INVALIDATED), DeviceError::Missing);
        assert_eq!(
            of(MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED),
            DeviceError::Missing
        );
        assert_eq!(of(HRESULT(-7)), DeviceError::Failed(-7));
    }
}
