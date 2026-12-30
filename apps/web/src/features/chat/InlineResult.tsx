import { ChartRenderer } from '../charts/ChartRenderer'
import type { ChatResultDto } from './api'

export interface InlineResultProps {
  result: ChatResultDto
}

export function InlineResult(props: InlineResultProps) {
  return (
    <div data-testid="inline-result" data-result-id={props.result.id}>
      <ChartRenderer
        spec={props.result.spec}
        columns={props.result.columns}
        rows={props.result.rows}
        title={props.result.title}
        truncated={props.result.truncated}
        rowCount={props.result.row_count}
      />
    </div>
  )
}
