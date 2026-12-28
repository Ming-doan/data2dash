import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
// @ts-expect-error ESM script without .d.ts
import { collectServerErrorCodes, extractApiErrorCodesFromRust } from './check-i18n.mjs'

describe('check-i18n server error extraction', () => {
  it('extracts single-line and multiline ApiError::new calls with trailing commas', () => {
    const rustSample = `
      if !allowed {
          return Err(ApiError::new(StatusCode::FORBIDDEN, "origin_not_allowed"));
      }
      Err(ApiError::new(
          StatusCode::SERVICE_UNAVAILABLE,
          "database_unavailable",
      ))
      let _ = ApiError::new(
          StatusCode::from_u16(429).unwrap(),
          "rate_limited",
      );
    `

    expect(extractApiErrorCodesFromRust(rustSample)).toEqual([
      'origin_not_allowed',
      'database_unavailable',
      'rate_limited',
    ])
  })

  it('collects the codes of every Rust file under a folder', () => {
    const dir = mkdtempSync(join(tmpdir(), 'd2d-codes-'))
    try {
      mkdirSync(join(dir, 'features'))
      writeFileSync(
        join(dir, 'features/health.rs'),
        'ApiError::new(\n    StatusCode::SERVICE_UNAVAILABLE,\n    "made_up_code",\n)',
      )
      expect(collectServerErrorCodes(dir).has('made_up_code')).toBe(true)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })
})
