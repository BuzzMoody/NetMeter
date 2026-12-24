# Contributing to NetMeter

Thanks for helping to make NetMeter better. You don't have to write code: a good problem report
or idea helps too.

## Report a problem or suggest a feature

- [**Report a problem**](https://github.com/BuzzMoody/NetMeter/issues/new?template=problem.yml) if something isn't working.
- [**Suggest a feature**](https://github.com/BuzzMoody/NetMeter/issues/new?template=suggestion.yml) if there's something you'd like
  NetMeter to do. If someone has [already suggested it](https://github.com/BuzzMoody/NetMeter/issues?q=is%3Aissue%20label%3Aenhancement%20sort%3Areactions-%2B1-desc), add a 👍 there instead.
- [**Report a security problem**](https://github.com/BuzzMoody/NetMeter/security/advisories/new) privately, not as a public issue.

Issues and pull requests are public. Leave out anything private, such as your name or network
name, and check your screenshots for it too.

## Change the code

For anything bigger than a small fix, please suggest it first, so you don't spend time on
something that doesn't fit.

### What fits NetMeter

- **Clean and minimal.** It should look like part of Windows 11, in light and dark mode and with
  any accent colour.
- **Smooth.** Things glide to their new place instead of jumping.
- **Fast and light.** It runs all day, so every bit of processor time and memory counts.
  It's plain Rust and Windows' own drawing, with no Electron or other web framework.

### Make your change

1. Fork the repository and make a branch from the latest `main`.
2. Read [NetMeter for developers](docs/development.md): how it works, how to build it and what
   each source file does.
3. To try your change, choose **Exit NetMeter** in the menu of the one you have running, then use
   `cargo run`. Only one copy can run at a time. Yours uses the same settings and history, and
   the Start menu and **Start with Windows** now open yours. To switch back, exit it and open
   `%LOCALAPPDATA%\Programs\NetMeter\NetMeter.exe`.
4. Run `cargo test`.
5. If you changed how something looks, check it on screen in light and dark mode.
6. If you changed how something is drawn or animated, compare NetMeter's CPU use in Task Manager
   before and after.
7. If people will notice the change, add a line under **Next** in [`CHANGELOG.md`](CHANGELOG.md).
   Write it for them, not for developers. Leave the version number alone: a release raises it.

### Open a pull request

Keep it to one change, and say:

- what's different and why
- what you tested, and what you didn't
- the CPU use before and after, if you measured it

Add a screenshot if it looks different. GitHub runs the tests on every pull request.

NetMeter is under the [MIT licence](LICENSE), and what you contribute is shared under it too.
