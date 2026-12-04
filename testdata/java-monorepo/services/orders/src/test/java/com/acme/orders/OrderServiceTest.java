package com.acme.orders;

import static org.junit.Assert.assertEquals;

import com.acme.platform.Money;
import java.util.List;
import org.junit.Test;

public class OrderServiceTest {
    @Test
    public void sumsLines() {
        var lines = List.of(new Money(250, "EUR"), new Money(100, "EUR"));
        assertEquals(350, new OrderService().totalCents(lines));
    }

    @Test(expected = IllegalArgumentException.class)
    public void rejectsMixedCurrencies() {
        new OrderService().total(List.of(new Money(1, "EUR"), new Money(1, "USD")));
    }
}
