//! Single-texture ownership for installed display textures.

use super::{MainWindow, release_images};
use gpui_kit::{Context, RenderImage};
use std::sync::Arc;

/// One texture currently installed in the window's sprite atlas.
///
/// Replacing or clearing the slot releases the previous image through
/// [`release_images`], so every owner of a single display texture goes through
/// the same deferred `drop_image` path. Multi-entry caches keep returning the
/// textures they evict; this type is for the "the window has one current
/// picture" case.
pub(super) struct TextureSlot<K> {
    value: Option<(K, Arc<RenderImage>)>,
}

impl<K> Default for TextureSlot<K> {
    fn default() -> Self {
        Self { value: None }
    }
}

impl<K> TextureSlot<K> {
    pub(super) fn as_ref(&self) -> Option<&(K, Arc<RenderImage>)> {
        self.value.as_ref()
    }

    pub(super) fn image(&self) -> Option<Arc<RenderImage>> {
        self.value.as_ref().map(|(_, image)| image.clone())
    }

    pub(super) fn is_some(&self) -> bool {
        self.value.is_some()
    }

    /// Install a new texture, releasing the previous atlas entry.
    pub(super) fn replace(
        &mut self,
        value: Option<(K, Arc<RenderImage>)>,
        cx: &mut Context<MainWindow>,
    ) {
        if let Some((_, previous)) = std::mem::replace(&mut self.value, value) {
            release_images(vec![previous], cx);
        }
    }
}
