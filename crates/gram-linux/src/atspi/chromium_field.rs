//! Chromium exposes block editors as a focused node with one U+FFFC per child.
//! Use each block's Text interface for real offsets and join the blocks for the core.

use std::{future::Future, ops::Range};

use atspi_proxies::{Interface, common::object_ref::ObjectRefOwned, text::TextProxy};
use futures::future::try_join_all;
use gram_core::platform::{PlatformError, PlatformResult, TextSnapshot};

use super::{
    Atspi, Field, MAX_DESCEND_NODES, Role, State, field_position, read_range, select,
    text_selection, unavailable,
};
use crate::chromium::{self, CommitRequest, FieldPosition};

/// Keep large composers below the accessibility bus's outstanding request limit.
async fn query_blocks<'a, T, U, F>(
    blocks: &'a [T],
    mut query: impl FnMut(&'a T) -> F,
) -> PlatformResult<Vec<U>>
where
    F: Future<Output = PlatformResult<U>>,
{
    let mut results = Vec::with_capacity(blocks.len());
    for chunk in blocks.chunks(16) {
        results.extend(try_join_all(chunk.iter().map(&mut query)).await?);
    }
    Ok(results)
}

impl Atspi {
    /// Recognize direct editable text blocks. The parent's placeholders describe structure
    /// here, unlike placeholders for links and inline objects inside a block.
    pub(super) async fn chromium_blocks(
        &self,
        root: &ObjectRefOwned,
        editor: &ObjectRefOwned,
    ) -> PlatformResult<Vec<ObjectRefOwned>> {
        let children = self
            .accessible(editor)
            .await?
            .get_children()
            .await
            .map_err(unavailable)?;
        if !(2..=MAX_DESCEND_NODES).contains(&children.len()) {
            return Ok(Vec::new());
        }
        let eligible = query_blocks(&children, |child| async {
            if child.is_null() || child.name() != root.name() {
                return Ok(false);
            }
            self.is_editable_block(child).await
        })
        .await?;
        if !eligible.into_iter().all(|editable| editable) {
            return Ok(Vec::new());
        }
        let text = self.text_for(editor).await?;
        let count = text.character_count().await.map_err(unavailable)?;
        if usize::try_from(count).ok() != Some(children.len()) {
            return Ok(Vec::new());
        }
        Ok(children)
    }

    async fn is_editable_block(&self, object: &ObjectRefOwned) -> PlatformResult<bool> {
        let node = self.accessible(object).await?;
        let role = node.get_role().await.map_err(unavailable)?;
        if !matches!(role, Role::Paragraph | Role::Section | Role::Heading) {
            return Ok(false);
        }
        let state = node.get_state().await.map_err(unavailable)?;
        Ok(state.contains(State::Editable)
            && !state.contains(State::ReadOnly)
            && node
                .get_interfaces()
                .await
                .map_err(unavailable)?
                .contains(Interface::Text))
    }

    pub(crate) async fn chromium_field<'a>(
        &'a self,
        field: &'a Field,
    ) -> PlatformResult<ChromiumField<'a>> {
        let editor = self.text(field).await?;
        if !field.blocks.is_empty() {
            let placeholder_text = read_range(&editor, 0..field.blocks.len()).await?;
            if !placeholder_text
                .chars()
                .eq(std::iter::repeat_n('\u{fffc}', field.blocks.len()))
            {
                return Err(PlatformError::Changed);
            }
        }
        let blocks = query_blocks(&field.blocks, |block| self.text_for(block)).await?;
        Ok(ChromiumField {
            atspi: self,
            field,
            editor,
            blocks,
        })
    }
}

/// A plain Chromium field or one joined from several AT-SPI block nodes.
pub(crate) struct ChromiumField<'a> {
    atspi: &'a Atspi,
    field: &'a Field,
    editor: TextProxy<'a>,
    blocks: Vec<TextProxy<'a>>,
}

impl ChromiumField<'_> {
    pub(crate) async fn verify_structure(&self) -> PlatformResult<()> {
        if !self.blocks.is_empty()
            && self
                .atspi
                .accessible(&self.field.object)
                .await?
                .get_children()
                .await
                .map_err(unavailable)?
                != self.field.blocks
        {
            return Err(PlatformError::Changed);
        }
        Ok(())
    }

    pub(crate) async fn snapshot(&self) -> PlatformResult<TextSnapshot> {
        self.verify_structure().await?;
        let snapshot = chromium::snapshot(self.position().await?, |range| self.read(range)).await?;
        self.verify_structure().await?;
        Ok(snapshot)
    }

    async fn layout(&self) -> PlatformResult<BlockLayout> {
        let lengths = query_blocks(&self.blocks, |block| async {
            let count = block.character_count().await.map_err(unavailable)?;
            usize::try_from(count).map_err(|_| PlatformError::Changed)
        })
        .await?;
        Ok(BlockLayout::new(lengths))
    }

    pub(crate) async fn position(&self) -> PlatformResult<FieldPosition> {
        if self.blocks.is_empty() {
            return field_position(&self.editor).await;
        }
        let layout = self.layout().await?;
        let positions = query_blocks(&self.blocks, |block| async {
            let (caret, selection) =
                futures::future::join(block.caret_offset(), text_selection(block)).await;
            Ok((caret.map_err(unavailable)?, selection?))
        })
        .await?;
        layout.position(positions)
    }

    pub(crate) async fn read(&self, range: Range<usize>) -> PlatformResult<String> {
        if self.blocks.is_empty() {
            return read_range(&self.editor, range).await;
        }
        let layout = self.layout().await?;
        if range.start > range.end || range.end > layout.count {
            return Err(PlatformError::Changed);
        }
        let mut text = String::new();
        for (index, block) in layout.blocks.iter().enumerate() {
            let start = range.start.max(block.start);
            let end = range.end.min(block.end);
            if start < end {
                let part =
                    read_range(&self.blocks[index], start - block.start..end - block.start).await?;
                if part.chars().count() != end - start {
                    return Err(PlatformError::Changed);
                }
                text.push_str(&part);
            }
            if index + 1 < self.blocks.len() && range.contains(&block.end) {
                text.push('\n');
            }
        }
        Ok(text)
    }

    pub(crate) async fn select(&self, range: Range<usize>) -> PlatformResult<()> {
        if self.blocks.is_empty() {
            return select(&self.editor, range).await;
        }
        let layout = self.layout().await?;
        let (index, block) = layout.owner(&range)?;
        self.verify_structure().await?;
        if !self
            .atspi
            .is_editable_block(&self.field.blocks[index])
            .await?
        {
            return Err(PlatformError::Changed);
        }
        select(
            &self.blocks[index],
            range.start - block.start..range.end - block.start,
        )
        .await
    }

    /// The add-on can match one block against the input method's surrounding text,
    /// even when the accessibility text for that block has inline objects.
    pub(crate) async fn commit_request<'r>(
        &self,
        request: &CommitRequest<'r>,
    ) -> PlatformResult<CommitRequest<'r>> {
        if self.blocks.is_empty() {
            return Ok(CommitRequest {
                range: request.range.clone(),
                ..*request
            });
        }
        let layout = self.layout().await?;
        if request.count != layout.count {
            return Err(PlatformError::Changed);
        }
        if request.replacement.contains(['\n', '\u{fffc}']) {
            return Err(PlatformError::Unsupported);
        }
        let (_, block) = layout.owner(&request.range)?;
        let window_start = block.start.max(request.start);
        let window_end = block
            .end
            .min(request.start + request.expected.chars().count());
        if window_start > request.range.start || window_end < request.range.end {
            return Err(PlatformError::Changed);
        }
        let byte = |offset: usize| {
            request
                .expected
                .char_indices()
                .nth(offset - request.start)
                .map_or(request.expected.len(), |(byte, _)| byte)
        };
        Ok(CommitRequest {
            range: request.range.start - block.start..request.range.end - block.start,
            count: block.len(),
            start: window_start - block.start,
            expected: &request.expected[byte(window_start)..byte(window_end)],
            ..*request
        })
    }
}

struct BlockLayout {
    blocks: Vec<Range<usize>>,
    count: usize,
}

impl BlockLayout {
    fn new(lengths: Vec<usize>) -> Self {
        let mut count = 0;
        let blocks = lengths
            .into_iter()
            .enumerate()
            .map(|(index, len)| {
                let start = count + usize::from(index > 0);
                count = start + len;
                start..count
            })
            .collect();
        Self { blocks, count }
    }

    fn owner(&self, range: &Range<usize>) -> PlatformResult<(usize, &Range<usize>)> {
        self.blocks
            .iter()
            .enumerate()
            .find(|(_, block)| block.start <= range.start && range.end <= block.end)
            .ok_or(PlatformError::Unsupported)
    }

    fn position(&self, positions: Vec<(i32, Option<(i32, i32)>)>) -> PlatformResult<FieldPosition> {
        let mut caret = None;
        let mut selection: Option<Range<usize>> = None;
        for (block, (offset, selected)) in self.blocks.iter().zip(positions) {
            let global = |offset| {
                usize::try_from(offset)
                    .ok()
                    .filter(|value| *value <= block.len())
                    .map(|local| block.start + local)
                    .ok_or(PlatformError::Changed)
            };
            if offset >= 0 && caret.replace(global(offset)?).is_some() {
                return Err(PlatformError::Changed);
            }
            if let Some((a, b)) = selected {
                let start = global(a.min(b))?;
                let end = global(a.max(b))?;
                match &mut selection {
                    Some(span) => span.end = end,
                    None => selection = Some(start..end),
                }
            }
        }
        Ok(FieldPosition {
            count: self.count,
            caret: caret.ok_or(PlatformError::Changed)?,
            selection: selection.filter(|span| !span.is_empty()),
        })
    }
}
