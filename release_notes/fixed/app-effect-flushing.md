gpui: Flush deferred work and observer notifications when launch and platform
callbacks finish, without waiting for another update. `AsyncApp::subscribe`
now activates the subscription before returning.
