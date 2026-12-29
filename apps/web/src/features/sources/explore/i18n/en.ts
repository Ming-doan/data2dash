export const exploreEn = {
  explore: {
    tabs: {
      label: 'Sources area',
      relationship: 'Relationship',
      sources: 'Sources',
      query: 'Query',
      new: 'Add new source',
    },
    soon: {
      relationship: 'The view of how tables are related is not built yet.',
      query: 'Writing queries is not built yet.',
    },
    tree: {
      label: 'Sources and tables',
      noTables: 'No tables',
      noColumns: 'No columns',
      retry: '{{ message }} Select to retry.',
    },
    search: {
      label: 'Search tables and columns',
      working: 'Searching',
      none: 'No table or column has this name.',
      more: 'Only the first 200 matches are shown. Type more to narrow the search.',
    },
    cell: {
      null: 'NULL',
      empty: '(empty)',
      binary: 'binary · {{ size }} bytes',
      binaryCut: 'binary · more than {{ size }} bytes',
      cut: 'cut',
      cutLong: 'This value was cut. Only its start is shown.',
      copiedCut: 'Copied (cut value)',
    },
    rows: {
      title: 'Table',
      label: 'Rows of {{ name }}',
      back: 'Back to tables',
      empty: 'This table has no rows.',
      position: 'Rows {{ from }} to {{ to }}',
      positionOf: 'Rows {{ from }} to {{ to }} of about {{ total }}',
      previous: 'Previous',
      next: 'Next',
      first: 'First page',
      unsorted: 'Show without sorting',
      offline: 'The list of tables stays. Start the runner, then retry.',
      offsetLimit:
        'The list ends at 10,000 rows. There is no primary key to page by, so later rows cannot be read here.',
      cutNote: 'Long values are cut. A copy holds only the part that is shown.',
    },
  },
} as const
