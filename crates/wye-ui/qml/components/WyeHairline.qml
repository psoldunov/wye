// WyeHairline (BLK-01): the inset line above every row of a card but the first, as wide as the row's content.
//
// API
//   host: AbstractFormDelegate   the row it is declared in
pragma ComponentBehavior: Bound
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

Kirigami.Separator {
    required property FormCard.AbstractFormDelegate host

    anchors {
        top: parent.top
        left: parent.left
        right: parent.right
        leftMargin: host.leftPadding
        rightMargin: host.rightPadding
    }
    visible: host.y > 0
}
