export type TreeNodeKind = 'source' | 'database' | 'schema' | 'table' | 'column' | 'folder' | 'item'

export interface TreeNode {
  id: string
  label: string
  kind?: TreeNodeKind | undefined
  meta?: string | undefined
  /** The node can be opened although `children` is not loaded yet. */
  hasChildren?: boolean | undefined
  children?: readonly TreeNode[] | undefined
  loading?: boolean | undefined
  disabled?: boolean | undefined
}

export interface FlatTreeItem {
  node: TreeNode
  depth: number
  isExpanded: boolean
  hasChildren: boolean
  parentId: string | undefined
  setSize: number
  posInSet: number
}

/** The visible nodes from top to bottom. A virtualiser takes its item count from this. */
export function flattenTree(
  nodes: readonly TreeNode[],
  expandedIds: ReadonlySet<string>,
): FlatTreeItem[] {
  const result: FlatTreeItem[] = []

  const walk = (list: readonly TreeNode[], depth: number, parentId: string | undefined) => {
    list.forEach((node, index) => {
      const hasChildren = Boolean(node.hasChildren || node.children?.length)
      const isExpanded = hasChildren && expandedIds.has(node.id)
      result.push({
        node,
        depth,
        isExpanded,
        hasChildren,
        parentId,
        setSize: list.length,
        posInSet: index + 1,
      })
      if (isExpanded && node.children) walk(node.children, depth + 1, node.id)
    })
  }

  walk(nodes, 1, undefined)
  return result
}
