# gram beta homepage

Build the site and start a local preview from the repository root.

```sh
sh site/build.sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/site
```

Open [the local preview](http://127.0.0.1:8000/). The build uses a shell and standard file commands. The preview also needs Python 3.

The build copies the homepage, stylesheet, writing demo module, and canonical artwork from `assets/icon/` into `target/site/`. That folder contains the files for a static host. All page assets use relative paths.

## Check the homepage

Use a private headless browser profile for scripted checks. Preview the page at desktop and mobile widths, including a 280 px demo area. Tab through the skip link, navigation, demo, and footer. Check visible focus and replay the demo with reduced motion enabled.

Disable JavaScript and reload. The same sample sentence must show its before and after text. Follow the internal links and check the GitHub destinations. The beta section must report that the download is unavailable until a verified candidate exists.

See the [demo guide](demo/README.md) for the component and its checks.
