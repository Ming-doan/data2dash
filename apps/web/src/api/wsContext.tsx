import { isServer } from '@solidjs/web'
import { createContext, onCleanup, onSettled, type ParentProps, useContext } from 'solid-js'
import { createLiveSocket, type LiveSocket, type LiveSocketOptions } from './ws'

const LiveSocketContext = createContext<LiveSocket>()

export interface LiveSocketProviderProps extends ParentProps {
  options?: LiveSocketOptions | undefined
  autoConnect?: boolean | undefined
}

export function LiveSocketProvider(props: LiveSocketProviderProps) {
  const socket = createLiveSocket(props.options)

  if (!isServer && (props.autoConnect ?? true)) {
    onSettled(() => {
      socket.connect()
    })
  }

  onCleanup(() => {
    socket.dispose()
  })

  return <LiveSocketContext value={socket}>{props.children}</LiveSocketContext>
}

export function useLiveSocket(): LiveSocket {
  return useContext(LiveSocketContext)
}
