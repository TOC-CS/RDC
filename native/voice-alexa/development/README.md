# Remote Desktop Commander on Alexa

This is a US English development draft for TOC Ministries. The interaction model asks about the last recorded app installation or reachability of a named device. It cannot start device operations.

For a separate development endpoint with guidance only, see the [Lambda package](lambda/README.md). It cannot return saved observations.

## Connect the existing host

Use the Alexa developer console to check the account for an existing Remote Desktop Commander custom skill. Keep its current settings and update only the development model if it already exists. For a new skill, use the draft metadata and the model from this directory's parent. The invocation name is **remote desktop commander**.

Run `python3 development/package.py /new/path/draft.zip` from the crate directory to assemble the draft. The archive has no service endpoint. Configure the verified host in the development console before testing. The package command never submits or publishes a skill.

On the existing host, verify the original Alexa request and establish the caller's RDC mapping before passing the unchanged body to `begin_verified_envelope`. Ordinary ASK metadata cannot establish that mapping. The adapter accepts version 1.0 objects up to 256 KiB and preserves the original request bytes for the intent parser. The inner request retains its 16 KiB limit.

Reject an invalid wrapper (`None`). For a valid turn, use the handling in the parent README. In particular, discard pending work for an end event without returning a response body. On a saved lookup, recheck the caller and current route at delivery. Keep the original deadline. Do not expose the private RDC gateway as the Alexa endpoint.

## One live check

In the development simulator, say “Alexa, ask remote desktop commander what was the saved app status for iPad.” Compare the spoken answer with the same saved observation. Then exercise Stop on an open turn. Record which provider and device produced audio. Text simulator output only verifies the provider response.

The [skill package format](https://developer.amazon.com/en-US/docs/alexa/smapi/skill-package-api-reference.html) and [request types](https://developer.amazon.com/en-US/docs/alexa/custom-skills/request-types-reference.html) describe the provider contract.
