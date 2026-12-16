### Command line and install

- Keep used or expired confirmations invalid when the computer clock changes. After a service
  restart, request new confirmations; old ones are no longer valid.
- A refusal because a confirmation expired, was already used, or came from before a service
  restart now says nothing was sent (`"sent": false`).
