# Front ends that are not Rust: the browser extension (18-onboarding.md,
# BEXT-01) and the GNOME Shell extension.
{
  lib,
  stdenvNoCC,
  runCommand,
  jq,
  zip,
  version,
}:
{
  # The unpacked extension of each browser family and one zip of each, as
  # `frontends/extension/build.sh` assembles them, and a third zip for the
  # Chrome Web Store: the Chromium build without its `key`, which the store
  # refuses (the item's own key gives it the same ID). Wye writes the
  # native-messaging manifests itself at run time (the service at every
  # start, or `wye extension install`); nothing here touches a browser's
  # directories.
  extension = stdenvNoCC.mkDerivation {
    pname = "wye-extension";
    inherit version;
    src = ../frontends/extension;
    nativeBuildInputs = [
      jq
      zip
    ];
    dontConfigure = true;
    buildPhase = ''
      runHook preBuild
      # Zips one tree reproducibly: a fixed order, and every file dated
      # 1980-01-01 (ZIP's first day), because zip stores each mtime.
      pack() {
        find "$1" -exec touch -h -d @315532800 {} +
        (cd "$1" && find . -type f | LC_ALL=C sort | TZ=UTC zip -X -q -@ "../$2")
      }
      for family in firefox chromium; do
        sh ./build.sh "$family" "$family"
        # Stamp the workspace version rather than trust the checked-in copy.
        jq --arg version ${lib.escapeShellArg version} '.version = $version' \
          "$family/manifest.json" > manifest.stamped.json
        mv manifest.stamped.json "$family/manifest.json"
        pack "$family" "wye-extension-$family.zip"
      done
      cp -r chromium chromium-webstore
      jq 'del(.key)' chromium/manifest.json > chromium-webstore/manifest.json
      pack chromium-webstore wye-extension-chromium-webstore.zip
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      mkdir -p $out/share/wye/extension
      for family in firefox chromium; do
        cp -r "$family" $out/share/wye/extension/
        cp "wye-extension-$family.zip" $out/share/wye/extension/
      done
      cp wye-extension-chromium-webstore.zip $out/share/wye/extension/
      runHook postInstall
    '';
    meta = {
      description = "Wye browser extension: send a link or page to Wye";
      homepage = "https://github.com/psoldunov/wye";
      license = lib.licenses.mit;
      platforms = lib.platforms.linux;
    };
  };

  # The GNOME Shell extension as packages ship it: the whole directory but its
  # README and tests, so the extension can add files without an edit here. Its
  # own derivation: editing it rebuilds no Rust.
  gnomeExtension = runCommand "wye-gnome-extension-${version}" { } ''
    extension=$out/share/gnome-shell/extensions/wye@dev.soldunov
    mkdir -p $extension
    cp -r ${../frontends/gnome-shell}/. $extension/
    chmod -R u+w $extension
    rm -f $extension/README.md $extension/test-*.mjs
    find $extension -type d -exec chmod 755 {} +
    find $extension -type f -exec chmod 644 {} +
  '';
}
