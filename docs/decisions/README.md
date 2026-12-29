# Architecture decisions

Use these records to understand why uterm behaves as it does. For supported
operations by backend, check the [protocol matrix](../protocol-matrix.md).

| Question | Decision |
| --- | --- |
| Can I run multiple FastAPI workers? | [One active control plane and SQLite persistence](ard-fastapi-durability-posture.md) |
| Can a slow browser stall everyone? | [Cloudflare byte acknowledgements and screen recovery](ard-cloudflare-backpressure.md) |
| What reaches a browser while it connects? | [Startup ordering and snapshot delivery](ard-startup-broadcast-window.md) |
| How does an SSH gateway identify a user? | [Registered keys and gateway login](ard-ssh-gateway-login.md) |
| When does the server refuse a connection? | [WebSocket handshake refusals](ard-websocket-auth-refusal.md) |
| How should we compare backends? | [Conformance strategy and coverage limits](ard-cross-backend-conformance-testing.md) |

Keep the decision, scope and evidence together. Put proposed APIs in
[feature designs](../design/) and deployment instructions in [operations](../operations/).
