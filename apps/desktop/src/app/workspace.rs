//! Pure workspace pane tree and tool selection state.

pub type PaneId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneTool {
    Terminal,
    Sftp,
    Editor,
    Monitor,
    RemoteDesktop,
}

impl PaneTool {
    /// SSH-only tools are hidden on local-shell panes; Remote Desktop works in any pane.
    pub fn is_remote_only(self) -> bool {
        matches!(self, Self::Sftp | Self::Editor | Self::Monitor)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspacePane {
    pub id: PaneId,
    pub tool: PaneTool,
    pub terminal_id: Option<u64>,
    pub is_local: bool,
    pub remote_desktop_only: bool,
}

impl WorkspacePane {
    /// Return whether `tool` is allowed inside this pane.
    pub fn supports_tool(&self, tool: PaneTool) -> bool {
        if self.remote_desktop_only {
            tool == PaneTool::RemoteDesktop
        } else if self.is_local {
            !tool.is_remote_only()
        } else {
            true
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneNode {
    Leaf(WorkspacePane),
    Split {
        id: PaneId,
        axis: SplitAxis,
        first: Box<PaneNode>,
        second: Box<PaneNode>,
    },
}

impl PaneNode {
    pub fn pane(&self, id: PaneId) -> Option<&WorkspacePane> {
        match self {
            Self::Leaf(pane) if pane.id == id => Some(pane),
            Self::Leaf(_) => None,
            Self::Split { first, second, .. } => first.pane(id).or_else(|| second.pane(id)),
        }
    }

    fn pane_mut(&mut self, id: PaneId) -> Option<&mut WorkspacePane> {
        match self {
            Self::Leaf(pane) if pane.id == id => Some(pane),
            Self::Leaf(_) => None,
            Self::Split { first, second, .. } => first.pane_mut(id).or_else(|| second.pane_mut(id)),
        }
    }

    fn split(
        &mut self,
        target: PaneId,
        branch_id: PaneId,
        axis: SplitAxis,
        new_pane: WorkspacePane,
    ) -> bool {
        match self {
            Self::Leaf(pane) if pane.id == target => {
                let mut inherited = new_pane;
                inherited.is_local = pane.is_local;
                inherited.remote_desktop_only = pane.remote_desktop_only;
                *self = Self::Split {
                    id: branch_id,
                    axis,
                    first: Box::new(Self::Leaf(pane.clone())),
                    second: Box::new(Self::Leaf(inherited)),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                first.split(target, branch_id, axis, new_pane.clone())
                    || second.split(target, branch_id, axis, new_pane)
            }
        }
    }

    fn first_pane(&self) -> PaneId {
        match self {
            Self::Leaf(pane) => pane.id,
            Self::Split { first, .. } => first.first_pane(),
        }
    }

    fn first_terminal(&self) -> Option<u64> {
        match self {
            Self::Leaf(pane) => (pane.tool == PaneTool::Terminal)
                .then_some(pane.terminal_id)
                .flatten(),
            Self::Split { first, second, .. } => {
                first.first_terminal().or_else(|| second.first_terminal())
            }
        }
    }

    pub fn first_tool(&self, tool: PaneTool) -> Option<PaneId> {
        match self {
            Self::Leaf(pane) => (pane.tool == tool).then_some(pane.id),
            Self::Split { first, second, .. } => {
                first.first_tool(tool).or_else(|| second.first_tool(tool))
            }
        }
    }

    fn contains_terminal(&self, id: u64) -> bool {
        match self {
            Self::Leaf(pane) => pane.terminal_id == Some(id),
            Self::Split { first, second, .. } => {
                first.contains_terminal(id) || second.contains_terminal(id)
            }
        }
    }

    fn without(self, target: PaneId) -> Option<Self> {
        match self {
            Self::Leaf(pane) => (pane.id != target).then_some(Self::Leaf(pane)),
            Self::Split {
                id,
                axis,
                first,
                second,
            } => match (first.without(target), second.without(target)) {
                (Some(first), Some(second)) => Some(Self::Split {
                    id,
                    axis,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (Some(child), None) | (None, Some(child)) => Some(child),
                (None, None) => None,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceLayout {
    pub root: PaneNode,
    pub active: PaneId,
    next_id: PaneId,
    last_terminal: u64,
}

impl WorkspaceLayout {
    pub fn new_with_kind(terminal_id: u64, is_local: bool) -> Self {
        Self {
            root: PaneNode::Leaf(WorkspacePane {
                id: 1,
                tool: PaneTool::Terminal,
                terminal_id: Some(terminal_id),
                is_local,
                remote_desktop_only: false,
            }),
            active: 1,
            next_id: 2,
            last_terminal: terminal_id,
        }
    }

    pub fn new_with_tool(tool: PaneTool, is_local: bool) -> Self {
        Self {
            root: PaneNode::Leaf(WorkspacePane {
                id: 1,
                tool,
                terminal_id: None,
                is_local,
                remote_desktop_only: tool == PaneTool::RemoteDesktop && !is_local,
            }),
            active: 1,
            next_id: 2,
            last_terminal: 0,
        }
    }

    pub fn select(&mut self, id: PaneId) -> bool {
        let Some(pane) = self.root.pane(id) else {
            return false;
        };
        self.active = id;
        if pane.tool == PaneTool::Terminal
            && let Some(terminal) = pane.terminal_id
        {
            self.last_terminal = terminal;
        }
        true
    }

    pub fn split(&mut self, id: PaneId, axis: SplitAxis, tool: PaneTool) -> Option<PaneId> {
        let pane = self.root.pane(id)?;
        if !pane.supports_tool(tool) {
            return None;
        }
        let branch_id = self.next_id;
        let new_id = branch_id.checked_add(1)?;
        let next = new_id.checked_add(1)?;
        if !self.root.split(
            id,
            branch_id,
            axis,
            WorkspacePane {
                id: new_id,
                tool,
                terminal_id: None,
                is_local: pane.is_local,
                remote_desktop_only: pane.remote_desktop_only,
            },
        ) {
            return None;
        }
        self.next_id = next;
        self.active = new_id;
        Some(new_id)
    }

    pub fn switch(&mut self, id: PaneId, tool: PaneTool) -> bool {
        let Some(pane) = self.root.pane_mut(id) else {
            return false;
        };
        if !pane.supports_tool(tool) {
            return false;
        }
        pane.tool = tool;
        self.select(id)
    }

    pub fn attach_terminal(&mut self, pane_id: PaneId, terminal_id: u64) -> bool {
        let Some(pane) = self.root.pane_mut(pane_id) else {
            return false;
        };
        pane.terminal_id = Some(terminal_id);
        pane.tool = PaneTool::Terminal;
        self.select(pane_id)
    }

    pub fn close(&mut self, id: PaneId) -> Option<WorkspacePane> {
        let removed = self.root.pane(id)?.clone();
        let remaining = self.root.clone().without(id)?;
        self.root = remaining;
        if self.active == id {
            self.active = self.root.first_pane();
        }
        self.select(self.active);
        Some(removed)
    }

    pub fn active_terminal(&self) -> Option<u64> {
        if let Some(pane) = self.root.pane(self.active)
            && pane.tool == PaneTool::Terminal
        {
            return pane.terminal_id;
        }
        if self.root.contains_terminal(self.last_terminal) {
            return Some(self.last_terminal);
        }
        self.root.first_terminal()
    }

    pub fn leaf_panes(&self) -> Vec<WorkspacePane> {
        let mut out = Vec::new();
        collect_leaves(&self.root, &mut out);
        out
    }

    pub fn is_split(&self) -> bool {
        matches!(self.root, PaneNode::Split { .. })
    }

    #[allow(dead_code)]
    pub fn toggle_root_axis(&mut self) -> bool {
        if let PaneNode::Split { axis, .. } = &mut self.root {
            *axis = match *axis {
                SplitAxis::Horizontal => SplitAxis::Vertical,
                SplitAxis::Vertical => SplitAxis::Horizontal,
            };
            true
        } else {
            false
        }
    }

    pub fn terminal_attached(&self, id: u64) -> bool {
        self.root.contains_terminal(id)
    }
}

fn collect_leaves(node: &PaneNode, out: &mut Vec<WorkspacePane>) {
    match node {
        PaneNode::Leaf(pane) => out.push(pane.clone()),
        PaneNode::Split { first, second, .. } => {
            collect_leaves(first, out);
            collect_leaves(second, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_switches_and_preserves_siblings_when_closing() {
        let mut layout = WorkspaceLayout::new_with_kind(11, false);
        let files = layout
            .split(1, SplitAxis::Horizontal, PaneTool::Sftp)
            .unwrap();
        let editor = layout
            .split(files, SplitAxis::Vertical, PaneTool::Editor)
            .unwrap();
        assert_eq!(layout.active, editor);
        assert!(layout.switch(files, PaneTool::Terminal));
        assert!(layout.attach_terminal(files, 22));
        assert_eq!(layout.active_terminal(), Some(22));
        assert_eq!(layout.close(files).unwrap().terminal_id, Some(22));
        assert_eq!(layout.root.pane(editor).unwrap().tool, PaneTool::Editor);
        assert_eq!(layout.root.pane(1).unwrap().terminal_id, Some(11));
        assert_eq!(layout.active_terminal(), Some(11));
        assert!(layout.close(editor).is_some());
        assert!(layout.close(1).is_none());
    }

    #[test]
    fn monitor_and_remote_desktop_tools_are_available_on_workspace_panes() {
        let mut layout = WorkspaceLayout::new_with_kind(11, false);
        assert!(layout.switch(1, PaneTool::Monitor));
        assert_eq!(layout.root.pane(1).unwrap().tool, PaneTool::Monitor);
        assert!(layout.switch(1, PaneTool::RemoteDesktop));
        assert_eq!(layout.root.pane(1).unwrap().tool, PaneTool::RemoteDesktop);

        let mut standalone = WorkspaceLayout::new_with_tool(PaneTool::RemoteDesktop, false);
        assert_eq!(
            standalone.root.pane(1).unwrap().tool,
            PaneTool::RemoteDesktop
        );
        assert!(!standalone.root.pane(1).unwrap().is_local);
        assert!(standalone.root.pane(1).unwrap().remote_desktop_only);
        assert!(!standalone.switch(1, PaneTool::Terminal));
        assert!(!standalone.switch(1, PaneTool::Sftp));
        assert!(!standalone.switch(1, PaneTool::Editor));
        assert!(!standalone.switch(1, PaneTool::Monitor));
        assert!(standalone.switch(1, PaneTool::RemoteDesktop));
        assert!(
            standalone
                .split(1, SplitAxis::Horizontal, PaneTool::Terminal)
                .is_none()
        );
        let rd_sibling = standalone
            .split(1, SplitAxis::Horizontal, PaneTool::RemoteDesktop)
            .expect("standalone RD split should allow RemoteDesktop");
        assert!(
            standalone
                .root
                .pane(rd_sibling)
                .unwrap()
                .remote_desktop_only
        );
    }

    #[test]
    fn first_remote_desktop_tool_survives_closing_the_first_pane() {
        let mut standalone = WorkspaceLayout::new_with_tool(PaneTool::RemoteDesktop, false);
        let sibling = standalone
            .split(1, SplitAxis::Horizontal, PaneTool::RemoteDesktop)
            .unwrap();
        assert_eq!(standalone.root.first_tool(PaneTool::RemoteDesktop), Some(1));
        assert!(standalone.close(1).is_some());
        assert_eq!(
            standalone.root.first_tool(PaneTool::RemoteDesktop),
            Some(sibling),
            "reopening must reuse the surviving pane instead of recreating pane 1"
        );
    }

    #[test]
    fn local_panes_hide_remote_only_tools_and_inherit_local_kind_on_split() {
        let mut layout = WorkspaceLayout::new_with_kind(21, true);
        assert!(layout.root.pane(1).unwrap().is_local);
        assert!(!layout.switch(1, PaneTool::Sftp));
        assert!(!layout.switch(1, PaneTool::Editor));
        assert!(!layout.switch(1, PaneTool::Monitor));
        assert!(layout.switch(1, PaneTool::RemoteDesktop));
        assert!(layout.switch(1, PaneTool::Terminal));
        assert_eq!(layout.root.pane(1).unwrap().tool, PaneTool::Terminal);

        let sibling = layout
            .split(1, SplitAxis::Horizontal, PaneTool::Terminal)
            .expect("split local pane");
        assert!(layout.root.pane(sibling).unwrap().is_local);
        assert!(layout.attach_terminal(sibling, 22));
        assert_eq!(layout.close(sibling).unwrap().terminal_id, Some(22));
        assert_eq!(layout.root.pane(1).unwrap().terminal_id, Some(21));
    }
}
