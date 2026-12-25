#!/usr/bin/env bash
# Publish the .deb and .rpm of a released version to packages.joyint.com/joy,
# where apt and dnf install and update joyint-joy from: fetch them from the
# GitHub release, write the package lists beside them, sign the lists, check
# them, upload everything. Called by `just publish-packages <version>`.
#
# Env: PACKAGES_SIGNING_KEY  ASCII-armored private OpenPGP key without a
#                            passphrase, the only key in it
#      PACKAGES_UPLOAD       rsync destination that is served as
#                            packages.joyint.com/joy (RSYNC_RSH, when set,
#                            is the ssh call rsync uses)
#
# Works in a new temporary directory and leaves it there, the signing key
# included: it is made for the release's runner, which is thrown away.
set -euo pipefail

product=joy
url=https://packages.joyint.com/$product
version=${1:?usage: packaging/linux/publish.sh <version>}
version=${version#v}
: "${PACKAGES_SIGNING_KEY:?set PACKAGES_SIGNING_KEY}"
: "${PACKAGES_UPLOAD:?set PACKAGES_UPLOAD}"
for t in curl gpg gpgv rsync apt-ftparchive createrepo_c; do
    command -v "$t" >/dev/null || { echo "$t not found (Debian, Ubuntu: apt install curl gnupg gpgv rsync apt-utils createrepo-c rpm-common)" >&2; exit 1; }
done

work=$(mktemp -d)
site=$work/site
mkdir -p "$site/apt/pool" "$site/rpm/packages"

# The packages, each checked against the .sha256 beside it on the release.
base=https://github.com/joyint/$product/releases/download/v$version
get() { curl -fsSL --proto '=https' --retry 6 --retry-delay 20 --retry-all-errors "$@"; }
fetch() {
    local name=$1 dir=$2 want have
    get -o "$dir/$name" "$base/$name"
    want=$(get "$base/$name.sha256" | cut -d' ' -f1)
    have=$(sha256sum "$dir/$name" | cut -d' ' -f1)
    [ "$want" = "$have" ] || { echo "$name does not match its .sha256" >&2; exit 1; }
}
for arch in amd64 arm64; do fetch "joyint-${product}_$version-1_$arch.deb" "$site/apt/pool"; done
for arch in x86_64 aarch64; do fetch "joyint-$product-$version-1.$arch.rpm" "$site/rpm/packages"; done

export GNUPGHOME=$work/gnupg
mkdir -m 700 "$GNUPGHOME"
gpg --batch --quiet --import <<<"$PACKAGES_SIGNING_KEY"
key=$(gpg --batch --with-colons --list-secret-keys | awk -F: '/^sec:/{s=1; next} s && /^fpr:/{print $10; s=0}')
[ "$(grep -c . <<<"$key")" = 1 ] || { echo "PACKAGES_SIGNING_KEY must hold exactly one secret key" >&2; exit 1; }
sign() { gpg --batch --yes --quiet --local-user "$key" "$@"; }
gpg --batch --armor --export "$key" >"$site/joyint.asc"

# apt: the list per architecture, and Release, which holds their checksums
# and is what gets signed.
cd "$site/apt"
for arch in amd64 arm64; do
    list=dists/stable/main/binary-$arch
    mkdir -p "$list"
    apt-ftparchive --arch "$arch" packages pool >"$list/Packages"
    gzip -9nk "$list/Packages"
done
apt-ftparchive \
    -o APT::FTPArchive::Release::Origin=Joyint \
    -o APT::FTPArchive::Release::Label=Joyint \
    -o APT::FTPArchive::Release::Suite=stable \
    -o APT::FTPArchive::Release::Codename=stable \
    -o APT::FTPArchive::Release::Architectures="amd64 arm64" \
    -o APT::FTPArchive::Release::Components=main \
    release dists/stable >"$work/Release"
mv "$work/Release" dists/stable/Release
sign --clearsign --output dists/stable/InRelease dists/stable/Release
sign --armor --detach-sign --output dists/stable/Release.gpg dists/stable/Release
# The one file a user adds, with the public key in it.
{
    printf 'Types: deb\nURIs: %s/apt\nSuites: stable\nComponents: main\nSigned-By:\n' "$url"
    sed -e 's/^$/./' -e 's/^/ /' "$site/joyint.asc"
} >"joyint-$product.sources"

# dnf: the list and its signature. The packages carry no signature of their
# own; the signed list holds their checksums.
cd "$site/rpm"
createrepo_c --quiet --no-database --general-compress-type gz .
sign --armor --detach-sign --output repodata/repomd.xml.asc repodata/repomd.xml
cat >"joyint-$product.repo" <<EOF
[joyint-$product]
name=Joyint $product
baseurl=$url/rpm
enabled=1
gpgcheck=0
repo_gpgcheck=1
gpgkey=$url/joyint.asc
EOF

# Nothing is uploaded that a client would refuse.
cd "$site"
gpg --batch --quiet --dearmor <joyint.asc >"$work/public.gpg"
gpgv --quiet --keyring "$work/public.gpg" --output "$work/signed" apt/dists/stable/InRelease
gpgv --quiet --keyring "$work/public.gpg" apt/dists/stable/Release.gpg apt/dists/stable/Release
gpgv --quiet --keyring "$work/public.gpg" rpm/repodata/repomd.xml.asc rpm/repodata/repomd.xml
for arch in amd64 arm64; do
    grep -qx "Version: $version-1" "apt/dists/stable/main/binary-$arch/Packages" \
        || { echo "the apt list for $arch lacks $version" >&2; exit 1; }
done
[ "$(gzip -dc rpm/repodata/*-primary.xml.gz | grep -c '<package type="rpm">')" = 2 ] \
    || { echo "the dnf list does not hold both packages" >&2; exit 1; }

# Packages first, then the lists that name them, the previous packages go
# last: at no moment does a list name a file that is not there.
chmod -R u=rwX,go=rX .
rsync -rt --relative apt/pool rpm/packages "$PACKAGES_UPLOAD/"
rsync -rt --delay-updates --delete-after ./ "$PACKAGES_UPLOAD/"
echo "published joyint-$product $version to $url"
