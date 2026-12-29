import { apiClient, throwApiError } from '../../api/client'
import type { components } from '../../api/schema.d'
import type { Locale } from '../../i18n/types'

export type Project = components['schemas']['Project']
export type CreateProjectInput = components['schemas']['CreateProject']
export type UpdateProjectInput = components['schemas']['UpdateProject']
export type ProjectRole = components['schemas']['ProjectRole']
export type InviteRole = components['schemas']['InviteRole']
export type ProjectMember = components['schemas']['ProjectMember']
export type ProjectInvitation = components['schemas']['ProjectInvitation']
export type MemberEvent = components['schemas']['MemberEvent']
export type MemberAction = components['schemas']['MemberAction']
export type AcceptedInvitation = components['schemas']['AcceptedInvitation']

export async function listProjects(signal?: AbortSignal): Promise<Project[]> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/projects',
    signal ? { signal } : undefined,
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function createProject(body: CreateProjectInput): Promise<Project> {
  const { data, error, response } = await apiClient.POST('/api/v1/projects', { body })
  if (data) return data
  throwApiError(response.status, error)
}

export async function getProject(id: string, signal?: AbortSignal): Promise<Project> {
  const { data, error, response } = await apiClient.GET('/api/v1/projects/{id}', {
    params: { path: { id } },
    ...(signal ? { signal } : {}),
  })
  if (data) return data
  throwApiError(response.status, error)
}

export async function updateProject(id: string, body: UpdateProjectInput): Promise<Project> {
  const { data, error, response } = await apiClient.PATCH('/api/v1/projects/{id}', {
    params: { path: { id } },
    body,
  })
  if (data) return data
  throwApiError(response.status, error)
}

export async function deleteProject(id: string, confirmName: string): Promise<void> {
  const { error, response } = await apiClient.DELETE('/api/v1/projects/{id}', {
    params: { path: { id } },
    body: { confirm_name: confirmName },
  })
  if (response.ok) return
  throwApiError(response.status, error)
}

export async function listMembers(
  projectId: string,
  signal?: AbortSignal,
): Promise<ProjectMember[]> {
  const { data, error, response } = await apiClient.GET('/api/v1/projects/{project_id}/members', {
    params: { path: { project_id: projectId } },
    ...(signal ? { signal } : {}),
  })
  if (data) return data
  throwApiError(response.status, error)
}

export async function changeMemberRole(
  projectId: string,
  memberId: string,
  role: InviteRole,
): Promise<ProjectMember> {
  const { data, error, response } = await apiClient.PATCH(
    '/api/v1/projects/{project_id}/members/{member_id}',
    {
      params: { path: { project_id: projectId, member_id: memberId } },
      body: { role },
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function removeMember(projectId: string, memberId: string): Promise<void> {
  const { error, response } = await apiClient.DELETE(
    '/api/v1/projects/{project_id}/members/{member_id}',
    {
      params: { path: { project_id: projectId, member_id: memberId } },
    },
  )
  if (response.ok) return
  throwApiError(response.status, error)
}

export async function leaveProject(projectId: string): Promise<void> {
  const { error, response } = await apiClient.POST('/api/v1/projects/{project_id}/leave', {
    params: { path: { project_id: projectId } },
  })
  if (response.ok) return
  throwApiError(response.status, error)
}

export async function listMemberLog(
  projectId: string,
  signal?: AbortSignal,
): Promise<MemberEvent[]> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/projects/{project_id}/members/log',
    {
      params: { path: { project_id: projectId } },
      ...(signal ? { signal } : {}),
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function listInvitations(
  projectId: string,
  signal?: AbortSignal,
): Promise<ProjectInvitation[]> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/projects/{project_id}/invitations',
    {
      params: { path: { project_id: projectId } },
      ...(signal ? { signal } : {}),
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function createInvitation(
  projectId: string,
  email: string,
  role: InviteRole,
  locale: Locale,
): Promise<ProjectInvitation> {
  const { data, error, response } = await apiClient.POST(
    '/api/v1/projects/{project_id}/invitations',
    {
      params: { path: { project_id: projectId } },
      body: { email, role },
      headers: { 'Accept-Language': locale },
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function resendInvitation(
  projectId: string,
  invitationId: string,
  locale: Locale,
): Promise<ProjectInvitation> {
  const { data, error, response } = await apiClient.POST(
    '/api/v1/projects/{project_id}/invitations/{invitation_id}/resend',
    {
      params: { path: { project_id: projectId, invitation_id: invitationId } },
      headers: { 'Accept-Language': locale },
    },
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function withdrawInvitation(projectId: string, invitationId: string): Promise<void> {
  const { error, response } = await apiClient.DELETE(
    '/api/v1/projects/{project_id}/invitations/{invitation_id}',
    {
      params: { path: { project_id: projectId, invitation_id: invitationId } },
    },
  )
  if (response.ok) return
  throwApiError(response.status, error)
}

export async function acceptInvitation(token: string): Promise<AcceptedInvitation> {
  const { data, error, response } = await apiClient.POST('/api/v1/invitations/accept', {
    body: { token },
  })
  if (data) return data
  throwApiError(response.status, error)
}
