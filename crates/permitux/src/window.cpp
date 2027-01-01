// Draws whatever page the Rust side describes and reports what the user does.
// There are no decisions here: every change goes to `Backend::send`, and the
// page that comes back is shown.
//
// Plain Qt Widgets are used because they need the least memory and repaint
// without leftovers, both without loading a graphics driver.

#include "permitux/src/window.h"
#include "permitux/src/backend.rs.h"

#include <QtWidgets>
#include <mutex>

namespace permitux {
namespace {

QString text(rust::Str s) { return QString::fromUtf8(s.data(), qsizetype(s.size())); }

/// A length that follows the font, like the spacing in other KDE programs.
int unit() {
    static const int height = QFontMetrics(QApplication::font()).height();
    return height;
}

/// Other names for an icon. The first of each is what KDE's themes have; the
/// others are what the themes of other desktops call something similar.
QStringList iconNames(const QString &name) {
    static const QStringList others[] = {
        {"applications-all", "view-app-grid-symbolic", "applications-other", "applications-system"},
        {"speedometer", "power-profile-performance-symbolic", "utilities-system-monitor"},
        {"configure", "preferences-system", "emblem-system-symbolic"},
        {"search", "edit-find"},
        {"edit-delete-remove", "edit-delete", "user-trash"},
        {"data-success", "emblem-ok", "object-select", "emblem-default"},
        {"data-warning", "dialog-warning"},
        {"dialog-cancel", "process-stop"},
        {"dialog-close", "window-close"},
        {"folder-add", "folder-new", "list-add"},
        {"camera-web", "camera-video", "camera-photo"},
        {"network-wireless", "network-workgroup"},
        {"security-high", "changes-prevent", "dialog-password"},
    };
    for (const QStringList &list : others)
        if (list.first() == name)
            return list;
    return {name};
}

/// An arrow such as "go-next", for the many themes that only have big coloured
/// ones or none. Empty for other names.
QIcon arrow(const QString &name) {
    static const QHash<QString, int> turns = {
        {"go-next-symbolic", 0}, {"go-down-symbolic", 90}, {"go-previous-symbolic", 180}, {"go-up-symbolic", 270}};
    if (!turns.contains(name))
        return {};
    QPixmap image(64, 64);
    image.fill(Qt::transparent);
    QPainter painter(&image);
    painter.setRenderHint(QPainter::Antialiasing);
    painter.translate(32, 32);
    painter.rotate(turns[name]);
    painter.setPen(QPen(Qt::black, 6, Qt::SolidLine, Qt::RoundCap, Qt::RoundJoin));
    painter.drawPolyline(QPolygon({{-9, -18}, {9, 0}, {-9, 18}}));
    painter.end();
    return QIcon(image);
}

/// Themes outside KDE draw their one-colour icons in a fixed dark grey. This
/// gives them the colour of the text beside them.
QIcon inTextColor(const QIcon &icon) {
    QIcon out;
    for (const int size : {16, 22, 32, 64}) {
        for (const auto &[mode, group, role] :
             {std::tuple(QIcon::Normal, QPalette::Active, QPalette::WindowText),
              std::tuple(QIcon::Selected, QPalette::Active, QPalette::HighlightedText),
              std::tuple(QIcon::Disabled, QPalette::Disabled, QPalette::WindowText)}) {
            QPixmap image = icon.pixmap(size);
            QPainter painter(&image);
            painter.setCompositionMode(QPainter::CompositionMode_SourceIn);
            painter.fillRect(image.rect(), QApplication::palette().color(group, role));
            painter.end();
            out.addPixmap(image, mode);
        }
    }
    return out;
}

/// An icon for PermiTux's own controls, whatever the theme calls it. Empty if
/// there is none at all; the text beside it then has to do.
QIcon themed(const QString &name) {
    for (const QString &n : iconNames(name)) {
        if (!n.endsWith("-symbolic") && QIcon::hasThemeIcon(n))
            return QIcon::fromTheme(n);
        const QString symbolic = n.endsWith("-symbolic") ? n : n + "-symbolic";
        if (QIcon::hasThemeIcon(symbolic))
            return inTextColor(QIcon::fromTheme(symbolic));
    }
    const QIcon drawn = arrow(name);
    return drawn.isNull() ? drawn : inTextColor(drawn);
}

/// An application's icon, or a general one.
QIcon icon(const QString &name) {
    if (name.startsWith("file://"))
        return QIcon(name.mid(7));
    const QIcon found = themed(name);
    return found.isNull() ? themed("application-x-executable") : found;
}

QColor mix(const QColor &a, const QColor &b, double share) {
    const auto part = [share](int x, int y) { return int(x + (y - x) * share); };
    return QColor(part(a.red(), b.red()), part(a.green(), b.green()), part(a.blue(), b.blue()));
}

/// Draws an icon only while it is visible, which keeps long lists light.
class IconView : public QWidget {
public:
    IconView(int size, QWidget *parent) : QWidget(parent) { setFixedSize(size, size); }

    void show(const QString &name) {
        if (name != m_name) {
            m_name = name;
            update();
        }
    }

protected:
    void paintEvent(QPaintEvent *) override {
        QPainter painter(this);
        icon(m_name).paint(&painter, rect(), Qt::AlignCenter, isEnabled() ? QIcon::Normal : QIcon::Disabled);
    }

private:
    QString m_name;
};

/// Text that is never read as HTML. Names of applications can contain anything.
QLabel *label(QWidget *parent, bool quiet = false) {
    auto *l = new QLabel(parent);
    l->setTextFormat(Qt::PlainText);
    l->setWordWrap(true);
    if (quiet) {
        QPalette p = l->palette();
        QColor c = p.color(QPalette::WindowText);
        c.setAlphaF(0.72f);
        p.setColor(QPalette::WindowText, c);
        l->setPalette(p);
    }
    return l;
}

/// The page title: one line, shortened when there is no room for it.
class Title : public QLabel {
public:
    using QLabel::QLabel;
    QSize minimumSizeHint() const override { return {unit() * 4, QLabel::minimumSizeHint().height()}; }

protected:
    void paintEvent(QPaintEvent *) override {
        QPainter painter(this);
        painter.drawText(rect(), Qt::AlignLeft | Qt::AlignVCenter,
                         fontMetrics().elidedText(text(), Qt::ElideRight, width()));
    }
};

class Switch : public QCheckBox {
public:
    using QCheckBox::QCheckBox;
    QSize sizeHint() const override { return {unit() * 2 + 4, unit() + 4}; }
    QSize minimumSizeHint() const override { return sizeHint(); }

protected:
    bool hitButton(const QPoint &pos) const override { return rect().contains(pos); }

    void paintEvent(QPaintEvent *) override {
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);
        painter.setOpacity(isEnabled() ? 1.0 : 0.45);
        const QColor ground = palette().color(QPalette::Window), ink = palette().color(QPalette::WindowText);
        const QColor accent = palette().color(QPalette::Highlight);
        const QRectF track = QRectF(rect()).adjusted(2, 4, -2, -4);
        const double radius = track.height() / 2;
        painter.setPen(hasFocus() ? QPen(mix(accent, ink, 0.5), 2) : QPen(isChecked() ? accent : mix(ground, ink, 0.4)));
        painter.setBrush(isChecked() ? accent : mix(ground, ink, 0.15));
        painter.drawRoundedRect(track, radius, radius);
        const double size = track.height() - 4;
        painter.setPen(Qt::NoPen);
        painter.setBrush(isChecked() ? palette().color(QPalette::HighlightedText) : mix(ground, ink, 0.7));
        painter.drawEllipse(QRectF(isChecked() ? track.right() - size - 2 : track.left() + 2, track.top() + 2, size, size));
    }
};

/// Scrolling the page must not change a setting the pointer happens to cross.
template <class T> class Calm : public T {
public:
    explicit Calm(QWidget *parent) : T(parent) { T::setFocusPolicy(Qt::StrongFocus); }

protected:
    void wheelEvent(QWheelEvent *event) override { event->ignore(); }
};

using Send = std::function<void(const char *what, const QString &key, const QString &value)>;

/// One line of a page: icon, text, and at most one control.
class Row : public QAbstractButton {
public:
    Row(const QJsonObject &row, Send send, QWidget *parent) : QAbstractButton(parent), m_send(std::move(send)) {
        const QString kind = row["control"].toString();
        m_key = row["key"].toString();
        m_clickable = !m_key.isEmpty() && (kind == "none" || kind == "expander");
        setFocusPolicy(m_clickable ? Qt::StrongFocus : Qt::NoFocus);
        setAttribute(Qt::WA_Hover, m_clickable);
        connect(this, &QAbstractButton::clicked, this, [this] {
            if (m_clickable)
                m_send("activate", m_key, {});
        });

        m_line = new QHBoxLayout(this);
        const int gap = unit() / 2;
        m_line->setContentsMargins(row["indent"].toBool() ? unit() * 2 : unit() * 2 / 3, gap, unit() * 2 / 3, gap);
        m_line->setSpacing(unit() * 2 / 3);
        if (!row["icon"].toString().isEmpty())
            m_line->addWidget(m_icon = new IconView(32, this));
        auto *words = new QVBoxLayout;
        words->setSpacing(0);
        words->addWidget(m_title = label(this));
        words->addWidget(m_text = label(this, true));
        m_text->setFont(QFontDatabase::systemFont(QFontDatabase::SmallestReadableFont));
        m_line->addLayout(words, 1);
        if (kind == "none" && !row["state"].toString().isEmpty()) {
            m_line->addWidget(m_state = label(this, true), 0);
            m_state->setAlignment(Qt::AlignRight | Qt::AlignVCenter);
        }
        control(kind);
        if (!row["remove"].toString().isEmpty()) {
            auto *button = new QToolButton(this);
            button->setAutoRaise(true);
            button->setIcon(themed("edit-delete-remove"));
            button->setText("Remove");
            button->setToolTip("Remove");
            connect(button, &QToolButton::clicked, this, [this] { m_send("activate", m_row["remove"].toString(), {}); });
            m_line->addWidget(button);
        }
        if (m_clickable)
            m_line->addWidget(m_arrow = new IconView(16, this));
        apply(row);
    }

    /// What makes a line different in kind, so that it cannot be updated.
    static QString shape(const QJsonObject &row) {
        const auto has = [&row](const char *field) { return row[QLatin1String(field)].toString().isEmpty() ? "0" : "1"; };
        return row["control"].toString() + has("icon") + has("state") + has("remove") + row["key"].toString() + '\n';
    }

    void apply(const QJsonObject &row) {
        if (row == m_row)
            return;
        const QJsonValue options = m_row["options"];
        m_row = row;
        const QString title = row["title"].toString(), note = row["text"].toString();
        m_title->setText(title);
        m_text->setText(note);
        m_text->setVisible(!note.isEmpty());
        setAccessibleName(title);
        setAccessibleDescription(note);
        if (m_icon)
            m_icon->show(row["icon"].toString());
        if (m_state)
            m_state->setText(row["state"].toString());
        if (m_arrow) {
            const bool folds = row["control"].toString() == "expander";
            m_arrow->show(!folds ? "go-next-symbolic" : row["on"].toBool() ? "go-up-symbolic" : "go-down-symbolic");
        }
        for (QWidget *w : {static_cast<QWidget *>(m_switch), static_cast<QWidget *>(m_choice), static_cast<QWidget *>(m_number)}) {
            if (w) {
                w->setAccessibleName(title);
                w->setAccessibleDescription(note);
            }
        }
        if (m_switch) {
            const QSignalBlocker quiet(m_switch);
            m_switch->setChecked(row["on"].toBool());
        }
        if (m_choice) {
            const QSignalBlocker quiet(m_choice);
            if (row["options"] != options) {
                m_choice->clear();
                for (const QJsonValue o : row["options"].toArray())
                    m_choice->addItem(o.toString());
                m_choice->setMinimumWidth(unit() * 12);
                m_choice->setMaximumWidth(unit() * 22);
                m_choice->view()->setMinimumWidth(m_choice->view()->sizeHintForColumn(0) + unit());
            }
            m_choice->setCurrentIndex(row["value"].toInt());
            m_choice->setToolTip(m_choice->sizeHint().width() > m_choice->maximumWidth() ? m_choice->currentText() : QString());
        }
        if (m_number) {
            const QSignalBlocker quiet(m_number);
            m_number->setRange(row["min"].toInt(), row["max"].toInt());
            m_number->setSingleStep(row["step"].toInt());
            if (m_number->value() != row["value"].toInt())
                m_number->setValue(row["value"].toInt());
        }
        setEnabled(row["enabled"].toBool());
        setVisible(row["visible"].toBool());
    }

    QString key() const { return m_key; }

    QWidget *focusTarget() {
        for (QWidget *w : {static_cast<QWidget *>(m_switch), static_cast<QWidget *>(m_choice), static_cast<QWidget *>(m_number)}) {
            if (w)
                return w;
        }
        return this;
    }

protected:
    void paintEvent(QPaintEvent *) override {
        if (!m_clickable || !(underMouse() || hasFocus()))
            return;
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);
        QColor accent = palette().color(QPalette::Highlight);
        painter.setPen(hasFocus() ? QPen(accent) : QPen(Qt::NoPen));
        accent.setAlpha(isDown() ? 80 : underMouse() ? 40 : 0);
        painter.setBrush(accent);
        painter.drawRoundedRect(QRectF(rect()).adjusted(2.5, 1.5, -2.5, -1.5), 4, 4);
    }

    void keyPressEvent(QKeyEvent *event) override {
        if (m_clickable && (event->key() == Qt::Key_Return || event->key() == Qt::Key_Enter))
            click();
        else
            QAbstractButton::keyPressEvent(event);
    }

private:
    void control(const QString &kind) {
        if (kind == "switch") {
            m_line->addWidget(m_switch = new Switch(this));
            connect(m_switch, &QCheckBox::toggled, this, [this](bool on) { m_send("change", m_key, on ? "true" : "false"); });
        } else if (kind == "choice") {
            m_line->addWidget(m_choice = new Calm<QComboBox>(this));
            connect(m_choice, &QComboBox::activated, this, [this](int i) { m_send("change", m_key, QString::number(i)); });
        } else if (kind == "number") {
            m_line->addWidget(m_number = new Calm<QSpinBox>(this));
            connect(m_number, &QSpinBox::valueChanged, this, [this](int n) { m_send("change", m_key, QString::number(n)); });
        }
    }

    Send m_send;
    QJsonObject m_row;
    QString m_key;
    bool m_clickable = false;
    QHBoxLayout *m_line = nullptr;
    QLabel *m_title = nullptr, *m_text = nullptr, *m_state = nullptr;
    IconView *m_icon = nullptr, *m_arrow = nullptr;
    QCheckBox *m_switch = nullptr;
    QComboBox *m_choice = nullptr;
    QSpinBox *m_number = nullptr;
};

/// The rounded box around the lines of one group.
class Card : public QWidget {
public:
    using QWidget::QWidget;

protected:
    void paintEvent(QPaintEvent *) override {
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);
        painter.setPen(mix(palette().color(QPalette::Window), palette().color(QPalette::WindowText), 0.15));
        painter.setBrush(palette().color(QPalette::Base));
        painter.drawRoundedRect(QRectF(rect()).adjusted(0.5, 0.5, -0.5, -0.5), 5, 5);
    }
};

struct GroupView {
    QLabel *title = nullptr, *text = nullptr;
    QList<Row *> rows;
};

/// Keeps the page in the middle and lines at a comfortable length.
class Scroll : public QScrollArea {
public:
    using QScrollArea::QScrollArea;

    void fit() {
        if (widget() && widget()->layout()) {
            const int side = qMax(unit(), (viewport()->width() - unit() * 42) / 2);
            widget()->layout()->setContentsMargins(side, unit() / 2, side, unit());
        }
    }

protected:
    void resizeEvent(QResizeEvent *event) override {
        fit();
        QScrollArea::resizeEvent(event);
    }
};

class Window;
std::mutex g_lock;
Window *g_window = nullptr;

class Window : public QWidget {
public:
    explicit Window(rust::Box<Backend> backend) : m_backend(std::move(backend)) {
        setWindowTitle("PermiTux");
        setWindowIcon(themed("security-high"));
        setMinimumSize(unit() * 34, unit() * 20);
        resize(QSize(unit() * 56, unit() * 42).boundedTo(screen()->availableSize() * 0.9));

        auto *whole = new QHBoxLayout(this);
        whole->setContentsMargins(0, 0, 0, 0);
        whole->setSpacing(0);
        whole->addWidget(sidebar());
        whole->addWidget(rule(QFrame::VLine));
        auto *right = new QVBoxLayout;
        right->setSpacing(0);
        right->addLayout(header());
        right->addWidget(rule(QFrame::HLine));
        right->addWidget(searchBar());
        m_scroll = new Scroll(this);
        m_scroll->setFrameShape(QFrame::NoFrame);
        m_scroll->setWidgetResizable(true);
        m_scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
        right->addWidget(m_scroll, 1);
        whole->addLayout(right, 1);

        m_notice = label(this);
        m_notice->setFrameShape(QFrame::StyledPanel);
        m_notice->setAutoFillBackground(true);
        m_notice->setBackgroundRole(QPalette::ToolTipBase);
        m_notice->setForegroundRole(QPalette::ToolTipText);
        m_notice->setMargin(unit() / 2);
        m_notice->setAlignment(Qt::AlignCenter);
        m_notice->hide();
        m_noticeTimer.setSingleShot(true);
        connect(&m_noticeTimer, &QTimer::timeout, m_notice, &QWidget::hide);

        const auto shortcut = [this](QKeySequence::StandardKey key, auto slot) {
            auto *s = new QShortcut(key, this);
            connect(s, &QShortcut::activated, this, slot);
        };
        shortcut(QKeySequence::Quit, [this] { close(); });
        shortcut(QKeySequence::Back, [this] { m_back->click(); });
        shortcut(QKeySequence::Find, [this] {
            if (!m_searchBar->isHidden())
                m_search->setFocus();
        });
        send("start");
        const std::lock_guard<std::mutex> guard(g_lock);
        g_window = this;
    }

    ~Window() override {
        const std::lock_guard<std::mutex> guard(g_lock);
        g_window = nullptr;
    }

    /// Another start of PermiTux asked for this window.
    void receive(const QString &request) {
        const QString token = QJsonDocument::fromJson(request.toUtf8())["token"].toString();
        if (!token.isEmpty())
            qputenv("XDG_ACTIVATION_TOKEN", token.toUtf8()); // Read by Qt right below.
        send("open", {}, request);
        setWindowState(windowState() & ~Qt::WindowMinimized);
        show();
        raise();
        activateWindow();
    }

protected:
    void closeEvent(QCloseEvent *event) override {
        if (!m_leaving && m_page["dirty"].toBool()) {
            event->ignore();
            send("close");
        }
    }

    void resizeEvent(QResizeEvent *) override { placeNotice(); }

    void changeEvent(QEvent *event) override {
        QWidget::changeEvent(event);
        // Colours derived from the theme are set when a page is built.
        if (event->type() == QEvent::PaletteChange && !m_page.isEmpty())
            build(m_page["groups"].toArray());
    }

private:
    QFrame *rule(QFrame::Shape shape) {
        auto *line = new QFrame(this);
        line->setFrameShape(shape);
        line->setFrameShadow(QFrame::Plain);
        line->setForegroundRole(QPalette::Mid);
        line->setFixedSize(shape == QFrame::VLine ? QSize(1, QWIDGETSIZE_MAX) : QSize(QWIDGETSIZE_MAX, 1));
        return line;
    }

    QWidget *sidebar() {
        m_sections = new QListWidget(this);
        m_sections->setFrameShape(QFrame::NoFrame);
        m_sections->setFixedWidth(unit() * 11);
        m_sections->setIconSize({22, 22});
        m_sections->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
        m_sections->setAccessibleName("Sections");
        const char *const list[][3] = {
            {"apps", "Applications", "applications-all"}, {"network", "Network", "network-wireless"},
            {"files", "Files and Folders", "folder"},     {"graphics", "Graphics", "video-display"},
            {"hardware", "Hardware", "camera-web"},       {"resources", "Resources", "speedometer"},
            {"profiles", "Profiles", "security-high"},    {"settings", "Settings", "configure"},
        };
        for (const auto &entry : list) {
            auto *item = new QListWidgetItem(themed(entry[2]), entry[1], m_sections);
            item->setData(Qt::UserRole, entry[0]);
            item->setSizeHint({0, unit() * 2});
        }
        // A click on the current section also leads back to its first page.
        connect(m_sections, &QListWidget::itemClicked, this,
                [this](QListWidgetItem *item) { send("section", item->data(Qt::UserRole).toString()); });
        connect(m_sections, &QListWidget::currentItemChanged, this, [this](QListWidgetItem *item) {
            if (item && !QApplication::mouseButtons())
                send("section", item->data(Qt::UserRole).toString());
        });
        return m_sections;
    }

    QToolButton *tool(const char *iconName, const QString &name) {
        auto *button = new QToolButton(this);
        button->setAutoRaise(true);
        button->setToolButtonStyle(Qt::ToolButtonTextBesideIcon);
        button->setIcon(themed(iconName));
        button->setText(name);
        return button;
    }

    QLayout *header() {
        auto *bar = new QHBoxLayout;
        const int gap = unit() / 3;
        bar->setContentsMargins(unit() * 2 / 3, gap, gap, gap);
        bar->setSpacing(gap);
        m_back = tool("go-previous-symbolic", "Back");
        m_back->setToolButtonStyle(Qt::ToolButtonIconOnly);
        m_back->setToolTip("Back");
        connect(m_back, &QToolButton::clicked, this, [this] { send("back"); });
        m_title = new Title(this);
        m_title->setTextFormat(Qt::PlainText);
        QFont font = m_title->font();
        font.setPointSizeF(font.pointSizeF() * 1.35);
        m_title->setFont(font);
        m_title->setMinimumHeight(unit() * 2);
        m_save = tool("document-save", "Save");
        m_save->setShortcut(QKeySequence::Save);
        connect(m_save, &QToolButton::clicked, this, [this] { send("save"); });
        bar->addWidget(m_back);
        bar->addWidget(m_title, 1);
        bar->addWidget(m_save);
        for (QToolButton *&button : m_buttons) {
            button = tool("", "");
            connect(button, &QToolButton::clicked, this, [this, button] { send("activate", button->property("key").toString()); });
            bar->addWidget(button);
        }
        return bar;
    }

    QWidget *searchBar() {
        m_searchBar = new QWidget(this);
        auto *bar = new QHBoxLayout(m_searchBar);
        bar->setContentsMargins(unit(), unit() / 2, unit(), 0);
        m_search = new QLineEdit(m_searchBar);
        m_search->setPlaceholderText("Search applications");
        m_search->setAccessibleName("Search applications");
        m_search->setClearButtonEnabled(true);
        m_search->addAction(themed("search"), QLineEdit::LeadingPosition);
        connect(m_search, &QLineEdit::textEdited, this, [this] { search(); });
        // The button that clears the field counts as a change, not as typing.
        connect(m_search, &QLineEdit::textChanged, this, [this] { search(); });
        m_filter = new QComboBox(m_searchBar);
        m_filter->setAccessibleName("Filter");
        connect(m_filter, &QComboBox::activated, this, [this](int i) { send("change", "filter", QString::number(i)); });
        bar->addWidget(m_search, 1);
        bar->addWidget(m_filter);
        return m_searchBar;
    }

    void search() {
        if (m_search->text() == m_page["query"].toString())
            return;
        const QByteArray value = QJsonDocument(QJsonArray{m_search->text()}).toJson(QJsonDocument::Compact);
        send("change", "search", QString::fromUtf8(value.mid(1, value.size() - 2)));
    }

    /// Reports what happened, then shows the page and does what came back.
    void send(const char *what, const QString &key = {}, const QString &value = {}) {
        if (m_asking)
            return;
        const QByteArray k = key.toUtf8(), v = value.toUtf8();
        const rust::String reply = m_backend->send(rust::Str(what), rust::Str(k.constData(), size_t(k.size())),
                                                   rust::Str(v.constData(), size_t(v.size())));
        const QJsonObject result = QJsonDocument::fromJson(QByteArray(reply.data(), qsizetype(reply.size()))).object();
        show(result["page"].toObject());
        for (const QJsonValue effect : result["effects"].toArray()) {
            const QString act = effect["do"].toString();
            if (act == "Notify")
                notify(effect["with"].toString());
            else if (act == "Ask")
                ask(effect["with"].toObject());
            else if (act == "PickFolder")
                pickFolder();
            else if (act == "Quit") {
                m_leaving = true;
                QApplication::quit();
            }
        }
    }

    using QWidget::show;

    void show(const QJsonObject &page) {
        const QJsonObject old = std::exchange(m_page, page);
        const bool turned = old["id"] != page["id"];

        {
            const QSignalBlocker quiet(m_sections);
            for (int i = 0; i < m_sections->count(); ++i) {
                m_sections->item(i)->setHidden(page["hidden"].toArray().contains(m_sections->item(i)->data(Qt::UserRole).toString()));
                if (m_sections->item(i)->data(Qt::UserRole) == page["section"].toVariant())
                    m_sections->setCurrentRow(i);
            }
        }
        m_back->setVisible(page["back"].toBool());
        m_title->setText(page["title"].toString());
        m_save->setVisible(page["editable"].toBool());
        m_save->setEnabled(page["dirty"].toBool());
        const QJsonArray buttons = page["buttons"].toArray();
        for (int i = 0; i < int(std::size(m_buttons)); ++i) {
            QToolButton *button = m_buttons[i];
            button->setVisible(i < buttons.size());
            if (i < buttons.size() && button->property("key") != buttons[i]["id"].toVariant()) {
                button->setProperty("key", buttons[i]["id"].toVariant());
                button->setText(buttons[i]["text"].toString());
                button->setIcon(themed(buttons[i]["icon"].toString()));
            }
        }
        m_searchBar->setVisible(page["search"].toBool());
        if (page["search"].toBool()) {
            if (m_filter->count() == 0) {
                for (const QJsonValue f : page["filters"].toArray())
                    m_filter->addItem(f.toString());
            }
            m_filter->setCurrentIndex(page["filter"].toInt());
            if (m_search->text() != page["query"].toString())
                m_search->setText(page["query"].toString());
        }

        const QJsonArray groups = page["groups"].toArray();
        if (!turned && shape(page) == m_shape) {
            for (qsizetype g = 0; g < groups.size(); ++g) {
                fill(m_groups[g], groups[g].toObject());
                const QJsonArray rows = groups[g]["rows"].toArray();
                for (qsizetype r = 0; r < rows.size(); ++r)
                    m_groups[g].rows[r]->apply(rows[r].toObject());
            }
            return;
        }
        // Coming back to a list shows the place where it was left.
        if (turned && page["back"].toBool() && !old["back"].toBool())
            m_listPlace = m_scroll->verticalScrollBar()->value();
        const int place = !turned ? m_scroll->verticalScrollBar()->value()
                          : old["back"].toBool() && !page["back"].toBool() && old["section"] == page["section"] ? m_listPlace
                                                                                                                 : 0;
        build(groups);
        m_scroll->verticalScrollBar()->setValue(place);
    }

    static QString shape(const QJsonObject &page) {
        QString out = page["empty"].toString();
        for (const QJsonValue g : page["groups"].toArray()) {
            out += "=\n";
            for (const QJsonValue r : g["rows"].toArray())
                out += Row::shape(r.toObject());
        }
        return out;
    }

    static void fill(const GroupView &view, const QJsonObject &group) {
        view.title->setText(group["title"].toString());
        view.title->setVisible(!group["title"].toString().isEmpty());
        view.text->setText(group["text"].toString());
        view.text->setVisible(!group["text"].toString().isEmpty());
    }

    void build(const QJsonArray &groups) {
        QString focused;
        for (const GroupView &g : std::as_const(m_groups)) {
            for (Row *row : g.rows) {
                if (row->isAncestorOf(QApplication::focusWidget()) || row->hasFocus())
                    focused = row->key();
            }
        }
        m_groups.clear();
        m_shape = shape(m_page);
        const Send forward = [this](const char *what, const QString &key, const QString &value) { send(what, key, value); };

        auto *content = new QWidget;
        auto *column = new QVBoxLayout(content);
        column->setSpacing(unit() / 3);
        for (const QJsonValue g : groups) {
            GroupView view;
            column->addSpacing(unit() / 2);
            column->addWidget(view.title = label(content));
            QFont bold = view.title->font();
            bold.setBold(true);
            view.title->setFont(bold);
            column->addWidget(view.text = label(content, true));
            view.text->setFont(QFontDatabase::systemFont(QFontDatabase::SmallestReadableFont));
            fill(view, g.toObject());
            auto *card = new Card(content);
            auto *lines = new QVBoxLayout(card);
            lines->setContentsMargins(1, 3, 1, 3);
            lines->setSpacing(0);
            for (const QJsonValue r : g["rows"].toArray()) {
                auto *row = new Row(r.toObject(), forward, card);
                lines->addWidget(row);
                view.rows.append(row);
            }
            column->addWidget(card);
            m_groups.append(view);
        }
        if (const QString empty = m_page["empty"].toString(); !empty.isEmpty()) {
            auto *note = label(content, true);
            note->setText(empty);
            note->setAlignment(Qt::AlignCenter);
            column->addSpacing(unit() * 5);
            column->addWidget(note);
        }
        column->addStretch(1);

        // The old page may be the one that is reporting a click right now.
        if (QWidget *previous = m_scroll->takeWidget()) {
            previous->hide();
            previous->deleteLater();
        }
        m_scroll->setWidget(content);
        m_scroll->fit();
        if (!focused.isEmpty()) {
            for (const GroupView &g : std::as_const(m_groups)) {
                for (Row *row : g.rows) {
                    if (row->key() == focused)
                        row->focusTarget()->setFocus();
                }
            }
        }
    }

    void notify(const QString &message) {
        m_notice->setText(message);
        placeNotice();
        m_notice->show();
        m_notice->raise();
        m_noticeTimer.start(5000);
        QAccessibleEvent event(m_notice, QAccessible::Alert);
        QAccessible::updateAccessibility(&event);
    }

    void placeNotice() {
        const int width = qMin(m_notice->fontMetrics().horizontalAdvance(m_notice->text()) + unit() * 2, m_scroll->width() - unit() * 2);
        const int height = m_notice->heightForWidth(width);
        const int left = m_sections->width() + (this->width() - m_sections->width() - width) / 2;
        m_notice->setGeometry(left, this->height() - height - unit(), width, height);
    }

    void answer(const QString &button, const QString &words) {
        m_asking = false;
        send("answer", button, words);
    }

    /// Closing a question without choosing counts as "cancel".
    void ask(const QJsonObject &question) {
        m_asking = true;
        const QJsonArray buttons = question["buttons"].toArray();
        if (!question["field"].toString().isEmpty()) {
            auto *dialog = new QInputDialog(this);
            dialog->setAttribute(Qt::WA_DeleteOnClose);
            dialog->setWindowTitle(question["title"].toString());
            dialog->setLabelText(question["field"].toString());
            dialog->setOkButtonText(buttons[0]["text"].toString());
            dialog->setMinimumWidth(unit() * 20);
            connect(dialog, &QInputDialog::finished, this, [this, dialog, buttons](int result) {
                answer(result == QDialog::Accepted ? buttons[0]["id"].toString() : "cancel", dialog->textValue());
            });
            dialog->open();
            return;
        }
        auto *box = new QMessageBox(QMessageBox::Question, "PermiTux", question["title"].toString(), QMessageBox::NoButton, this);
        box->setAttribute(Qt::WA_DeleteOnClose);
        box->setTextFormat(Qt::PlainText);
        box->setInformativeText(question["text"].toString());
        for (const QJsonValue b : buttons) {
            const QString id = b["id"].toString();
            auto *button = box->addButton(b["text"].toString(), id == "cancel" ? QMessageBox::RejectRole
                                                                : id == "save" ? QMessageBox::AcceptRole
                                                                               : QMessageBox::DestructiveRole);
            button->setIcon(themed(b["icon"].toString()));
            button->setProperty("id", id);
            if (id == "cancel")
                box->setEscapeButton(button);
            if (id == "save" || (id == "cancel" && !box->defaultButton()))
                box->setDefaultButton(button);
        }
        connect(box, &QMessageBox::finished, this, [this, box] {
            const QAbstractButton *pressed = box->clickedButton();
            answer(pressed ? pressed->property("id").toString() : "cancel", {});
        });
        // Questions look the same everywhere. Only folders are picked with the
        // desktop's own dialog, so this is not set for good.
        QCoreApplication::setAttribute(Qt::AA_DontUseNativeDialogs, true);
        box->open();
        QCoreApplication::setAttribute(Qt::AA_DontUseNativeDialogs, false);
    }

    void pickFolder() {
        auto *dialog = new QFileDialog(this, "Choose a folder", QDir::homePath());
        dialog->setAttribute(Qt::WA_DeleteOnClose);
        dialog->setFileMode(QFileDialog::Directory);
        dialog->setOption(QFileDialog::ShowDirsOnly);
        connect(dialog, &QFileDialog::fileSelected, this, [this](const QString &path) { send("folder", path); });
        dialog->open();
    }

    rust::Box<Backend> m_backend;
    QJsonObject m_page;
    QString m_shape;
    QList<GroupView> m_groups;
    QListWidget *m_sections = nullptr;
    QToolButton *m_back = nullptr, *m_save = nullptr, *m_buttons[2] = {};
    Title *m_title = nullptr;
    QWidget *m_searchBar = nullptr;
    QLineEdit *m_search = nullptr;
    QComboBox *m_filter = nullptr;
    Scroll *m_scroll = nullptr;
    QLabel *m_notice = nullptr;
    QTimer m_noticeTimer;
    int m_listPlace = 0;
    bool m_asking = false, m_leaving = false;
};

struct Application {
    explicit Application(rust::Str desktop_id) : app(argc, argv) {
        // The first is how Wayland finds the launcher and its icon, the second X11.
        QGuiApplication::setDesktopFileName(text(desktop_id));
        QCoreApplication::setApplicationName(text(desktop_id));
        QGuiApplication::setApplicationDisplayName("PermiTux");
        // Small desktops and window managers often set no icon theme at all.
        for (const char *theme : {"Adwaita", "breeze", "Papirus", "Yaru", "Mint-Y", "elementary", "gnome"}) {
            const QStringList folders = QIcon::themeSearchPaths();
            if (std::any_of(folders.begin(), folders.end(), [theme](const QString &folder) {
                    return QFile::exists(folder + "/" + theme + "/index.theme");
                })) {
                QIcon::setFallbackThemeName(theme);
                break;
            }
        }
    }

    char name[9] = "permitux";
    char *argv[2] = {name, nullptr};
    int argc = 1;
    QApplication app;
};

} // namespace

std::int32_t run_window(rust::Box<Backend> backend, rust::Str desktop_id) {
    Application a(desktop_id);
    Window window(std::move(backend));
    static_cast<QWidget &>(window).show();
    return QApplication::exec();
}

bool deliver(rust::Str request) {
    const std::lock_guard<std::mutex> guard(g_lock);
    if (!g_window)
        return false;
    return QMetaObject::invokeMethod(
        g_window, [words = text(request)] { g_window->receive(words); }, Qt::QueuedConnection);
}

bool run_prompt(rust::Str desktop_id, rust::Str kind, rust::Str title, rust::Str body) {
    Application a(desktop_id);
    const bool error = text(kind) == "error";
    QMessageBox box(error ? QMessageBox::Critical : QMessageBox::Warning, "PermiTux", text(title));
    QCoreApplication::setAttribute(Qt::AA_DontUseNativeDialogs, true);
    box.setTextFormat(Qt::PlainText);
    box.setInformativeText(text(body));
    QPushButton *yes = nullptr;
    if (!error) {
        yes = box.addButton(text(kind) == "loosen" ? "Open Once" : "Open Anyway", QMessageBox::AcceptRole);
        yes->setIcon(themed("media-playback-start"));
    }
    // Has the focus, so pressing Enter never gives up a protection.
    QPushButton *no = box.addButton(error ? "Close" : "Cancel", QMessageBox::RejectRole);
    no->setIcon(themed(error ? "dialog-close" : "dialog-cancel"));
    box.setDefaultButton(no);
    box.setEscapeButton(no);
    box.exec();
    return yes && box.clickedButton() == yes;
}

} // namespace permitux
