# RDC plugin presentation

The owner approved the RDC design for release under TOC Ministries. The publisher must display exactly that name on every public surface. Keep publication pending until the actual listing passes the visual review below. Private development can continue independently.

## Approved identity and descriptions

| Field | Proposed value |
|---|---|
| Display name | RDC |
| Full product name | Remote Desktop Commander |
| Author and developer | TOC Ministries |
| Short description | Remote Desktop Commander |
| Logo | The existing RDC logo in `rdc/assets/rdc-logo.png` |

The short description is 24 characters, within the documented public submission limit of 30. The display name remains RDC.

### Package description

Remote Desktop Commander by TOC Ministries: a free, MIT-licensed local worker for compatible MCP clients, with files, durable jobs, independent browsers, owner consent, embedded previews, and optional device adapters.

### Long description

Remote Desktop Commander (RDC) is an independent TOC Ministries project: a free, MIT-licensed local worker for self-hosted use with compatible MCP clients. Manage files and durable jobs, use independent browsers, and request saved-password fills with owner consent. The embedded live preview requires MCP Apps support; display modes depend on the host. Optional Android ADB and Appium adapters support configured Android, iPhone, and iPad workflows. Appium requires owner device setup, UiAutomator2 or XCUITest, and a compatible driver host. Native input uses the selected device's screen. This portable package requires an installed RDC command and configured worker; owner grants and OS permissions apply.

## Retired listings

Keep retired private listings uninstalled and resolve their removal. Preserve the independent development connection. Never reuse a private device connection in the public package. A change to source metadata or a tool refresh cannot establish the displayed publisher or logo. Verify the rendered result.

## Public distribution

Public directory publisher names come from the selected verified developer or business identity, regardless of the publisher name in the ZIP. Publishing as TOC Ministries would require the appropriate verified business identity and the applicable submission checks. This is separate from private App presentation and does not require changing the user's general ChatGPT profile as a substitute.

Each owner must connect their own worker, credentials, and devices. The current private connection is not a public multiuser service. Mobile driver setup, OS permissions, compatible MCP transport, and MCP Apps host support remain requirements. Live hardware and host-rendering qualification are recorded separately in [verification](VERIFICATION.md) and [mobile setup](MOBILE.md).

## Official references

- [Connect and test your plugin](https://developers.openai.com/plugins/deploy/connect-chatgpt), tool/resource metadata refresh and host verification.
- [Upload and submit your plugin](https://developers.openai.com/plugins/deploy/submission), publishing identity and listing fields.
- [Plugin submission errors](https://developers.openai.com/plugins/deploy/submission-errors), developer identity defaults and presentation limits.

## Public directory preparation, December 3

Use RDC as the product name, Remote Desktop Commander as the subtitle and TOC Ministries as the verified developer. Keep the supplied blue RDC icon with the green pointer intact. Both listing themes and both composer themes use the same original PNG. The brand test pins the exact file. Check the actual directory preview, composer, support pages, demo and screenshots visually before submission. Package fields alone do not confirm the displayed byline.

The existing owner tunnel must stay private. For a public web release, verify a separately hosted HTTPS service with account and device isolation, user consent and recovery scoped to each account. The local package remains a development source. A desktop-only directory release needs separate eligibility. Never supply private owner credentials to reviewers.

### Update behavior

After initial directory publication, OpenAI checks eligible hosted server changes automatically. Deployments, local worker upgrades and package releases have separate lifecycles. Changes to listing metadata, branding, instructions or package configuration require a new ZIP. Keep the existing public identity for updates. Do not create another private listing to ship an update.

On pushes and pull requests, the plugin-update job checks the branding and reports which changes affect the package or runtime. It takes effect in repositories containing this workflow. Run python scripts/rdc_plugin_update.py --base BASE_COMMIT locally for the same comparison. The --require-public-inputs option exits unsuccessfully for missing hosted release inputs. It cannot verify deployment, publisher identity, review approval or directory appearance. There is no automatic publication step.

Hold publication until all superseded ChatGPT listings are removed, the publisher is verified as TOC Ministries, the deployment passes user isolation checks and the review package is accepted. Verify discovery and a scoped read on a clean installation after each release.

## Mandatory owner branding review

Use RDC as the product name and Remote Desktop Commander as its subtitle. The sole public identity is TOC Ministries. Never use an individual name, personal contact address or personal account attribution in listing text, credits, images, examples, demos, release notes or public communications. Use the exact supplied logo. Stop if the platform substitutes a personal byline, initials, generic artwork or any other identity.

Before final publication or confirmation, inspect the actual OpenAI publisher selection and every available preview or test installation. Check directory search, details, installation, installed listing, composer, settings and all publication media. Inspect light and dark appearances wherever supported. Check every visible name and icon against the approved originals. If any surface is inaccessible, missing or wrong, leave its review pending and keep publication on hold. Source files and mockups cannot establish rendered appearance.

Keep review evidence private. Run python scripts/rdc_brand_review.py RELEASE.zip PRIVATE_REVIEW.json against the exact planned archive. The review record identifies the archive hash, verified publisher and removal status. For each screen it includes reviewed_and_correct and evidence entries with file and sha256. Record approval only after actual visual review. A changed archive requires new verification. This local check verifies files and review records only. It never submits, publishes or changes a platform account.
