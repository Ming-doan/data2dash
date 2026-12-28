const ADJECTIVES = [
  'Amber',
  'Arctic',
  'Bold',
  'Bright',
  'Calm',
  'Cedar',
  'Clear',
  'Coastal',
  'Copper',
  'Crisp',
  'Dawn',
  'Deep',
  'Delta',
  'Early',
  'Emerald',
  'Fine',
  'First',
  'Fresh',
  'Golden',
  'Grand',
  'Harbor',
  'High',
  'Keen',
  'Light',
  'Linen',
  'Maple',
  'Misty',
  'Modern',
  'Noble',
  'North',
  'Olive',
  'Open',
  'Quiet',
  'Rapid',
  'Sharp',
  'Silver',
  'Steady',
  'Stone',
  'Warm',
  'Wide',
] as const

const NOUNS = [
  'Anchor',
  'Atlas',
  'Basin',
  'Beacon',
  'Bridge',
  'Brook',
  'Canyon',
  'Chart',
  'Compass',
  'Cove',
  'Crest',
  'Field',
  'Forest',
  'Forge',
  'Garden',
  'Glade',
  'Grove',
  'Harbor',
  'Haven',
  'Horizon',
  'Index',
  'Island',
  'Ledger',
  'Meadow',
  'Mesa',
  'Metric',
  'Orchard',
  'Outpost',
  'Peak',
  'Pier',
  'Plain',
  'Plateau',
  'Plaza',
  'Point',
  'Quarry',
  'Ridge',
  'River',
  'Signal',
  'Summit',
  'Valley',
] as const

function randomIndex(length: number): number {
  const buf = new Uint32Array(1)
  const limit = Math.floor(0x1_0000_0000 / length) * length
  let value = 0
  do {
    crypto.getRandomValues(buf)
    value = buf[0] ?? 0
  } while (value >= limit)
  return value % length
}

export function randomProjectName(): string {
  const adj = ADJECTIVES[randomIndex(ADJECTIVES.length)]
  const noun = NOUNS[randomIndex(NOUNS.length)]
  return `${adj} ${noun}`
}
