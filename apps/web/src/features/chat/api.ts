import { apiClient, throwApiError } from '../../api/client'
import type { components } from '../../api/schema.d'

type Schemas = components['schemas']

export type ChatSummary = Schemas['ChatSummary']
export type ChatDetail = Schemas['ChatDetail']
export type ChatTurnDto = Schemas['ChatTurnDto']
export type ChatTurnStatus = Schemas['ChatTurnStatus']
export type ChatStepDto = Schemas['ChatStepDto']
export type ChatResultDto = Schemas['ChatResultDto']
export type AskPromptDto = Schemas['AskPromptDto']
export type SendMessageResponse = Schemas['SendMessageResponse']
export type TurnEventsPage = Schemas['TurnEventsPage']
export type ChatTurnStreamEvent = Schemas['ChatTurnStreamEvent']

export async function listChats(projectId: string, signal?: AbortSignal): Promise<ChatSummary[]> {
  const { data, error, response } = await apiClient.GET('/api/v1/projects/{project_id}/chats', {
    params: { path: { project_id: projectId } },
    ...(signal ? { signal } : {}),
  })
  if (data) return data
  throwApiError(response.status, error)
}

export async function createChat(projectId: string, title?: string): Promise<ChatSummary> {
  const { data, error, response } = await apiClient.POST('/api/v1/projects/{project_id}/chats', {
    params: { path: { project_id: projectId } },
    body: title !== undefined ? { title } : {},
  })
  if (data) return data
  throwApiError(response.status, error)
}

export async function getChat(
  projectId: string,
  chatId: string,
  signal?: AbortSignal,
): Promise<ChatDetail> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/projects/{project_id}/chats/{chat_id}',
    {
      params: { path: { project_id: projectId, chat_id: chatId } },
      ...(signal ? { signal } : {}),
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function deleteChat(projectId: string, chatId: string): Promise<void> {
  const { error, response } = await apiClient.DELETE(
    '/api/v1/projects/{project_id}/chats/{chat_id}',
    {
      params: { path: { project_id: projectId, chat_id: chatId } },
    },
  )
  if (response.ok) return
  throwApiError(response.status, error)
}

export async function sendMessage(
  projectId: string,
  chatId: string,
  text: string,
): Promise<SendMessageResponse> {
  const { data, error, response } = await apiClient.POST(
    '/api/v1/projects/{project_id}/chats/{chat_id}/messages',
    {
      params: { path: { project_id: projectId, chat_id: chatId } },
      body: { text },
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function cancelOrDequeueTurn(
  projectId: string,
  chatId: string,
  turnId: string,
): Promise<void> {
  const { error, response } = await apiClient.DELETE(
    '/api/v1/projects/{project_id}/chats/{chat_id}/turns/{turn_id}',
    {
      params: { path: { project_id: projectId, chat_id: chatId, turn_id: turnId } },
    },
  )
  if (response.ok) return
  throwApiError(response.status, error)
}

export async function retryTurn(
  projectId: string,
  chatId: string,
  turnId: string,
): Promise<ChatTurnDto> {
  const { data, error, response } = await apiClient.POST(
    '/api/v1/projects/{project_id}/chats/{chat_id}/turns/{turn_id}/retry',
    {
      params: { path: { project_id: projectId, chat_id: chatId, turn_id: turnId } },
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function listTurnEvents(
  projectId: string,
  chatId: string,
  turnId: string,
  afterSeq = 0,
): Promise<TurnEventsPage> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/projects/{project_id}/chats/{chat_id}/turns/{turn_id}/events',
    {
      params: {
        path: { project_id: projectId, chat_id: chatId, turn_id: turnId },
        query: { after_seq: afterSeq },
      },
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function getChatResult(
  projectId: string,
  chatId: string,
  resultId: string,
): Promise<ChatResultDto> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/projects/{project_id}/chats/{chat_id}/results/{result_id}',
    {
      params: { path: { project_id: projectId, chat_id: chatId, result_id: resultId } },
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}
