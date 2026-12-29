export type ScriptParamValue =
  string | number | boolean | null | ScriptParamValue[] | { [key: string]: ScriptParamValue }

export type ScriptRow = Record<string, unknown>

export interface QueryColumn {
  readonly name: string
  readonly canonical_type: string
  readonly nullable: boolean
}

export interface QueryResult {
  readonly columns: QueryColumn[]
  readonly rows: ScriptRow[]
  readonly truncated: boolean
}

export interface FetchOptions {
  method?: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE' | 'HEAD'
  headers?: Record<string, string>
  body?: string | Uint8Array
}

export interface FetchResponse {
  readonly status: number
  readonly ok: boolean
  readonly url: string
  readonly headers: Readonly<Record<string, string>>
  text(): Promise<string>
  json(): Promise<unknown>
  bytes(): Promise<Uint8Array>
  arrayBuffer(): Promise<ArrayBuffer>
}

export type ScriptLogLevel = 'debug' | 'info' | 'warn' | 'error'

export interface ScriptContext {
  readonly params: Readonly<Record<string, ScriptParamValue>>
  query(name: string, params?: Record<string, ScriptParamValue>): Promise<QueryResult>
  fetch(url: string, options?: FetchOptions): Promise<FetchResponse>
  log(level: ScriptLogLevel, ...args: unknown[]): void
  log(...args: unknown[]): void
}

export type ScriptEntrypoint = (ctx: ScriptContext) => ScriptRow[] | Promise<ScriptRow[]>

declare global {
  const ctx: ScriptContext
}

declare module 'html' {
  export interface HtmlAttributeMap {
    [key: string]: string
  }

  export class HTMLElement {
    readonly tagName: string
    readonly rawTagName: string
    readonly id: string
    readonly classNames: string
    readonly innerHTML: string
    readonly outerHTML: string
    readonly text: string
    readonly textContent: string
    readonly attributes: HtmlAttributeMap
    readonly childNodes: HTMLElement[]
    getAttribute(key: string): string | undefined
    querySelector(selector: string): HTMLElement | null
    querySelectorAll(selector: string): HTMLElement[]
    closest(selector: string): HTMLElement | null
  }

  export function parse(data: string, options?: Record<string, unknown>): HTMLElement
  export function valid(data: string, options?: Record<string, unknown>): boolean
}

declare module 'csv' {
  export interface CsvParseOptions {
    skipFirstRow?: boolean
    columns?: string[]
    separator?: string
    trimLeadingSpace?: boolean
    comment?: string
    lazyQuotes?: boolean
    fieldsPerRecord?: number
  }

  export function parse(
    input: string,
    options?: CsvParseOptions,
  ): Array<string[] | Record<string, string | undefined>>

  export function stringify(
    data: Array<unknown[] | Record<string, unknown>>,
    options?: {
      columns?: string[]
      headers?: boolean
      separator?: string
      bom?: boolean
    },
  ): string
}

declare module 'date' {
  export function format(date: Date | number | string, formatStr: string): string
  export function parseISO(argument: string): Date
  export function addDays(date: Date | number | string, amount: number): Date
  export function subDays(date: Date | number | string, amount: number): Date
  export function addHours(date: Date | number | string, amount: number): Date
  export function addMonths(date: Date | number | string, amount: number): Date
  export function differenceInDays(
    dateLeft: Date | number | string,
    dateRight: Date | number | string,
  ): number
  export function startOfDay(date: Date | number | string): Date
  export function endOfDay(date: Date | number | string): Date
  export function startOfMonth(date: Date | number | string): Date
  export function endOfMonth(date: Date | number | string): Date
  export function startOfWeek(date: Date | number | string): Date
  export function endOfWeek(date: Date | number | string): Date
  export function isValid(date: unknown): boolean
}

declare module 'stats' {
  export function mean(x: number[]): number
  export function average(x: number[]): number
  export function median(x: number[]): number
  export function min(x: number[]): number
  export function max(x: number[]): number
  export function sum(x: number[]): number
  export function variance(x: number[]): number
  export function standardDeviation(x: number[]): number
  export function quantile(x: number[], p: number): number
  export function linearRegression(data: number[][]): { m: number; b: number }
  export function linearRegressionLine(mb: { m: number; b: number }): (x: number) => number
  export function sampleCorrelation(x: number[], y: number[]): number
}
